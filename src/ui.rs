use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDate, TimeZone, Utc};
use iced::border::Radius;
use iced::event::{self, Event as IcedEvent};
use iced::font::{self, Font};
use iced::futures::SinkExt;
use iced::keyboard::{self, key::Named};
use iced::widget::{
    Space, Stack, button, checkbox, column, container, image, mouse_area, qr_code, rich_text, row,
    scrollable, slider, span, text, text_editor, text_input,
};
use iced::window;
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Shadow, Subscription, Task,
    Theme, Vector,
};
use tokio::sync::mpsc;

use crate::audio::{AudioPlayer, VoiceRecorder};
use crate::formatting::{self, TextSegment};
use crate::icons;
use crate::link_preview;
use crate::media::{self, AnimatedFrame};
use crate::models::{
    AppSettings, CallLogEntry, CallOutcome, ChannelPost, ChannelSummary, Chat, ChatActivityKind,
    ChatMediaKind, ChatMessage, ChatPresenceStatus, CommunitySummary, ConnectionStatus,
    ContactCardData, ContactProfileData, GroupInfoData, GroupMemberAction, LinkPreviewData,
    LocationData, MediaDownloadState, MessageMediaInfo, MessageReceiptEntry, MessageReceiptStatus,
    PollMessageData, PreviewMediaBadge, RecentStickerItem, ReplyTarget, SharedItemsBundle,
    StatusContactGroup, StatusItem, StatusMediaKind, WaCommand, WaEvent, avatar_initials,
    chat_subtitle, display_name_from_jid, format_chat_list_time, format_date_separator,
    format_file_size, format_last_seen_pt, format_media_duration, format_receipt_timestamp,
    is_raw_identifier, normalize_phone_to_jid, split_preview_media_prefix, strip_device_suffix,
};
use crate::notify;
use crate::sticker_tray;
use crate::storage::AppStorage;
use crate::video_player::VideoPlayer;
use crate::wa;

const MESSAGES_DB_PATH: &str = "zap_messages.db";
const MESSAGE_LOAD_LIMIT: usize = 200;
const MAX_MEDIA_HANDLES: usize = 120;
const MAX_MEDIA_DECODE_BATCH: usize = 16;
const MEDIA_DECODE_CHUNK_SIZE: usize = 4;
const MAX_INLINE_IMAGE_DECODE_SIDE: u32 = 640;
const MAX_THUMB_DECODE_SIDE: u32 = 480;
const MAX_STICKER_DECODE_SIDE: u32 = 320;
const EXTRA_AVATAR_RGBA_SIZE: u32 = 96;
const MAX_AUTO_DOWNLOAD_PER_SYNC: usize = 15;
const MAX_AUTO_DOWNLOAD_AUDIO_PER_SYNC: usize = 10;
const MAX_ANIMATED_STICKER_FRAMES: usize = 30;
const MAX_VISIBLE_STICKER_SCAN: usize = 14;
const MAX_ACTIVE_ANIMATED_STICKERS: usize = 4;
const MAX_CACHED_ANIMATED_STICKERS: usize = 16;
const STICKER_TICK_MS: u64 = 120;
const VIDEO_TICK_MS: u64 = 33;
const STATUS_TICK_MS: u64 = 50;
const STATUS_DEFAULT_SECS: f64 = 5.0;
const STATUS_QUICK_REACTIONS: [&str; 6] = ["😍", "😂", "😮", "😢", "🙏", "👏"];
const AUDIO_TICK_MS: u64 = 100;
const PRESENCE_TICK_MS: u64 = 1000;
const TYPING_EXPIRY_SECS: u64 = 10;
const COMPOSING_THROTTLE_SECS: u64 = 4;
const EDIT_WINDOW_SECS: i64 = 900;
const AUDIO_WAVEFORM_BARS: usize = 30;
const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];
const MEDIA_MAX_WIDTH: f32 = 280.0;
const MEDIA_MAX_HEIGHT: f32 = 320.0;
const CHANNEL_MEDIA_MAX_WIDTH: f32 = 460.0;
const CHANNEL_MEDIA_MAX_HEIGHT: f32 = 420.0;
const STICKER_SIZE: f32 = 156.0;
const MEDIA_GRID_CELL: f32 = 92.0;
const SIDEBAR_SEARCH_ID: &str = "sidebar_search_input";
const CHAT_SEARCH_ID: &str = "chat_search_input";
const STATUS_REPLY_ID: &str = "status_reply_input";

// Paleta escura neutra inspirada no WhatsApp Desktop moderno
const BG_RAIL: Color = Color::from_rgb(0.114, 0.122, 0.122); // #1D1F1F
const BG_SIDEBAR: Color = Color::from_rgb(0.086, 0.090, 0.090); // #161717
const BG_HEADER: Color = Color::from_rgb(0.086, 0.090, 0.090); // #161717
const BG_CHAT_CANVAS: Color = Color::from_rgb(0.051, 0.055, 0.055); // #0D0E0E
const BG_SURFACE: Color = Color::from_rgb(0.141, 0.149, 0.149); // #242626
const BG_CHAT_HOVER: Color = Color::from_rgb(0.125, 0.133, 0.133); // #202222
const BG_CHAT_ACTIVE: Color = Color::from_rgb(0.180, 0.184, 0.184); // #2E2F2F
const BG_BUBBLE_OUT: Color = Color::from_rgb(0.078, 0.302, 0.216); // #144D37
const BG_BUBBLE_IN: Color = Color::from_rgb(0.141, 0.149, 0.149); // #242626
const BG_QUOTE_IN: Color = Color::from_rgb(0.102, 0.110, 0.110); // #1A1C1C
const BG_QUOTE_OUT: Color = Color::from_rgb(0.055, 0.231, 0.165); // #0E3B2A
const BG_CHIP_ACTIVE: Color = Color::from_rgb(0.063, 0.208, 0.161); // #103529
const BG_MENU: Color = Color::from_rgb(0.137, 0.145, 0.145); // #232525
const BG_DATE_PILL: Color = Color::from_rgb(0.114, 0.122, 0.122); // #1D1F1F
const BG_MODAL: Color = Color::from_rgb(0.114, 0.122, 0.122); // #1D1F1F
const BG_BACKDROP: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.65);
const BG_ERROR: Color = Color::from_rgb(0.420, 0.125, 0.145);
const BG_INFO: Color = Color::from_rgb(0.063, 0.250, 0.175);
const ACCENT: Color = Color::from_rgb(0.129, 0.753, 0.388); // #21C063
const ACCENT_BRIGHT: Color = Color::from_rgb(0.145, 0.827, 0.400); // #25D366
const TEXT_PRIMARY: Color = Color::from_rgb(0.945, 0.949, 0.953); // #F1F2F3
const TEXT_MUTED: Color = Color::from_rgb(0.557, 0.576, 0.588); // #8E9396
const TEXT_SUBTLE: Color = Color::from_rgb(0.420, 0.443, 0.459); // #6B7175
const BORDER_SUBTLE: Color = Color::from_rgb(0.149, 0.157, 0.157); // #262828
const DANGER: Color = Color::from_rgb(0.945, 0.361, 0.427); // #F15C6D
const STATUS_WARN: Color = Color::from_rgb(0.925, 0.706, 0.235);
const RECEIPT_BLUE: Color = Color::from_rgb(0.325, 0.741, 0.922); // #53BDEB
const BG_LIGHTBOX: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.88);
const RIGHT_PANEL_WIDTH: f32 = 350.0;
const CHAT_SCROLL_ID: &str = "chat_messages_scroll";
const WA_GREEN: Color = Color::from_rgb(0.0, 0.659, 0.518); // #00A884
const STAR_GOLD: Color = Color::from_rgb(0.961, 0.761, 0.259); // #F5C242
const LINK_BLUE: Color = Color::from_rgb(0.325, 0.741, 0.922); // #53BDEB
const MAX_LINK_PREVIEWS_PER_CHAT: usize = 10;
const RECENT_STICKERS_LIMIT: usize = 36;
const STATUS_BG_COLORS: [u32; 8] = [
    0xFF005C4B, // WhatsApp teal dark
    0xFF1F7A8C, // ocean blue
    0xFF6B4C9A, // plum
    0xFFBF4E30, // terracotta
    0xFF2E7D32, // forest green
    0xFF37474F, // slate
    0xFFC2185B, // berry
    0xFF8C6D1F, // amber
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailSection {
    Chats,
    Calls,
    Status,
    Channels,
    Communities,
    Archived,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusRingState {
    None,
    Unviewed,
    Viewed,
}

struct StatusViewerState {
    sender_jid: String,
    item_idx: usize,
    video_player: Option<VideoPlayer>,
    video_path: Option<String>,
    current_frame: Option<image::Handle>,
    elapsed_secs: f64,
    duration_secs: f64,
    paused: bool,
    last_tick: Instant,
    reply_text: String,
}

impl StatusViewerState {
    fn new(sender_jid: String, item_idx: usize) -> Self {
        Self {
            sender_jid,
            item_idx,
            video_player: None,
            video_path: None,
            current_frame: None,
            elapsed_secs: 0.0,
            duration_secs: STATUS_DEFAULT_SECS,
            paused: false,
            last_tick: Instant::now(),
            reply_text: String::new(),
        }
    }

    fn stop_video(&mut self) {
        if let Some(mut p) = self.video_player.take() {
            p.stop();
        }
        self.video_path = None;
        self.current_frame = None;
    }
}

#[derive(Debug, Clone)]
enum StatusComposerMode {
    Text,
    Media { file_path: String, is_video: bool },
}

#[derive(Debug, Clone)]
struct StatusComposerState {
    mode: StatusComposerMode,
    text_or_caption: String,
    bg_argb: u32,
}

#[derive(Debug, Clone)]
struct FollowChannelModalState {
    input: String,
}

#[derive(Debug, Clone)]
struct CreateCommunityModalState {
    name: String,
    description: String,
}

#[derive(Debug, Clone)]
struct NewCallModalState {
    phone: String,
    is_video: bool,
}

#[derive(Debug, Clone)]
struct IncomingCallBanner {
    #[allow(dead_code)]
    call_id: String,
    caller_name: String,
    peer_jid: String,
    is_video: bool,
}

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

fn preview_badge_icon(badge: PreviewMediaBadge) -> &'static [u8] {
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

fn section_for_chat_filter(filter: ChatFilter) -> RailSection {
    if filter == ChatFilter::Archived {
        RailSection::Archived
    } else {
        RailSection::Chats
    }
}

fn filter_for_rail_section(section: RailSection, current: ChatFilter) -> ChatFilter {
    match section {
        RailSection::Archived => ChatFilter::Archived,
        RailSection::Chats if current == ChatFilter::Archived => ChatFilter::All,
        _ => current,
    }
}

fn color_from_argb(argb: u32) -> Color {
    let a = ((argb >> 24) & 0xFF) as f32 / 255.0;
    let r = ((argb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((argb >> 8) & 0xFF) as f32 / 255.0;
    let b = (argb & 0xFF) as f32 / 255.0;
    Color::from_rgba(r, g, b, if a <= 0.0 { 1.0 } else { a })
}

fn safe_display_name(name: &str, fallback_jid: &str) -> String {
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

fn format_subscriber_count(count: u64) -> String {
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

fn format_compact_count(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

#[derive(Debug, Clone, Copy)]
struct UiPalette {
    is_light: bool,
    bg_rail: Color,
    bg_sidebar: Color,
    bg_header: Color,
    bg_chat_canvas: Color,
    bg_surface: Color,
    bg_chat_hover: Color,
    bg_chat_active: Color,
    bg_bubble_out: Color,
    bg_bubble_in: Color,
    bg_quote_in: Color,
    bg_quote_out: Color,
    bg_chip_active: Color,
    bg_menu: Color,
    bg_date_pill: Color,
    bg_modal: Color,
    bg_code: Color,
    text_primary: Color,
    text_muted: Color,
    text_subtle: Color,
    border_subtle: Color,
    link_color: Color,
}

impl UiPalette {
    const fn dark() -> Self {
        Self {
            is_light: false,
            bg_rail: BG_RAIL,
            bg_sidebar: BG_SIDEBAR,
            bg_header: BG_HEADER,
            bg_chat_canvas: BG_CHAT_CANVAS,
            bg_surface: BG_SURFACE,
            bg_chat_hover: BG_CHAT_HOVER,
            bg_chat_active: BG_CHAT_ACTIVE,
            bg_bubble_out: BG_BUBBLE_OUT,
            bg_bubble_in: BG_BUBBLE_IN,
            bg_quote_in: BG_QUOTE_IN,
            bg_quote_out: BG_QUOTE_OUT,
            bg_chip_active: BG_CHIP_ACTIVE,
            bg_menu: BG_MENU,
            bg_date_pill: BG_DATE_PILL,
            bg_modal: BG_MODAL,
            bg_code: Color::from_rgba(0.0, 0.0, 0.0, 0.30),
            text_primary: TEXT_PRIMARY,
            text_muted: TEXT_MUTED,
            text_subtle: TEXT_SUBTLE,
            border_subtle: BORDER_SUBTLE,
            link_color: LINK_BLUE,
        }
    }

    const fn light() -> Self {
        Self {
            is_light: true,
            bg_rail: Color::from_rgb(0.941, 0.949, 0.961),        // #F0F2F5
            bg_sidebar: Color::from_rgb(1.0, 1.0, 1.0),           // #FFFFFF
            bg_header: Color::from_rgb(0.941, 0.949, 0.961),      // #F0F2F5
            bg_chat_canvas: Color::from_rgb(0.937, 0.918, 0.886), // #EFEAE2
            bg_surface: Color::from_rgb(0.941, 0.949, 0.961),     // #F0F2F5
            bg_chat_hover: Color::from_rgb(0.961, 0.965, 0.969),  // #F5F6F7
            bg_chat_active: Color::from_rgb(0.910, 0.925, 0.937), // #E8ECEF
            bg_bubble_out: Color::from_rgb(0.851, 0.992, 0.827),  // #D9FDD3
            bg_bubble_in: Color::from_rgb(1.0, 1.0, 1.0),         // #FFFFFF
            bg_quote_in: Color::from_rgb(0.941, 0.949, 0.961),    // #F0F2F5
            bg_quote_out: Color::from_rgb(0.812, 0.945, 0.788),   // #CFF1C9
            bg_chip_active: Color::from_rgb(0.847, 0.953, 0.886), // #D8F3E2
            bg_menu: Color::from_rgb(1.0, 1.0, 1.0),              // #FFFFFF
            bg_date_pill: Color::from_rgb(1.0, 1.0, 1.0),         // #FFFFFF
            bg_modal: Color::from_rgb(1.0, 1.0, 1.0),             // #FFFFFF
            bg_code: Color::from_rgba(0.0, 0.0, 0.0, 0.08),
            text_primary: Color::from_rgb(0.067, 0.106, 0.129),   // #111B21
            text_muted: Color::from_rgb(0.400, 0.467, 0.506),     // #667781
            text_subtle: Color::from_rgb(0.525, 0.588, 0.627),    // #8696A0
            border_subtle: Color::from_rgb(0.886, 0.906, 0.918),  // #E2E7EA
            link_color: Color::from_rgb(0.008, 0.451, 0.761),     // #0273C2
        }
    }
}

fn palette_for(theme: &Theme) -> UiPalette {
    match theme {
        Theme::Light => UiPalette::light(),
        _ => UiPalette::dark(),
    }
}

fn scaled_font_size(base: f32, font_scale: f32) -> f32 {
    let clamped = font_scale.clamp(0.8, 1.3);
    (base * clamped).round()
}

fn format_bytes_human(bytes: u64) -> String {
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

fn extract_mention_query(text_before_cursor: &str) -> Option<(usize, String)> {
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

fn extract_text_before_cursor(content: &text_editor::Content) -> String {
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

fn is_album_eligible(msg: &ChatMessage) -> bool {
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
enum MessageDisplayItem<'a> {
    Single(&'a ChatMessage),
    Album(Vec<&'a ChatMessage>),
}

fn group_messages_for_display<'a>(messages: &[&'a ChatMessage]) -> Vec<MessageDisplayItem<'a>> {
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

fn compute_quote_jump_offset(messages: &[ChatMessage], target_id: &str) -> Option<f32> {
    let idx = messages.iter().position(|m| m.id == target_id)?;
    if messages.len() <= 1 {
        return Some(0.0);
    }
    let dist_from_bottom = (messages.len() - 1 - idx) as f32 / (messages.len() - 1) as f32;
    Some(dist_from_bottom.clamp(0.0, 1.0))
}

fn open_url_in_browser(url: &str) -> Result<(), String> {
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

fn filter_mention_candidates(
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

fn collect_media_decode_targets(media: &MessageMediaInfo, out: &mut Vec<(String, u32)>) {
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

fn decode_media_to_rgba(path: &str, max_side: u32) -> Result<(u32, u32, Vec<u8>), String> {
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

fn decode_circular_avatar_to_rgba(path: &str, size: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read avatar {path}: {e}"))?;
    let img =
        ::image::load_from_memory(&bytes).map_err(|e| format!("decode avatar {path}: {e}"))?;
    let circular = crate::avatars::make_circular_avatar(img, size);
    let (w, h) = circular.dimensions();
    Ok((w, h, circular.into_raw()))
}

fn select_active_animated_sticker_paths(msgs: &[ChatMessage]) -> HashSet<String> {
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

fn chat_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new(CHAT_SCROLL_ID)
}

fn sidebar_search_id() -> iced::widget::Id {
    iced::widget::Id::new(SIDEBAR_SEARCH_ID)
}

fn chat_search_id() -> iced::widget::Id {
    iced::widget::Id::new(CHAT_SEARCH_ID)
}

fn in_chat_search_matches(messages: &[ChatMessage], query: &str) -> Vec<String> {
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

fn next_lightbox_zoom(current: f32) -> f32 {
    if current < 1.25 {
        1.5
    } else if current < 1.75 {
        2.0
    } else {
        1.0
    }
}

fn zoom_out_lightbox(current: f32) -> f32 {
    if current > 1.75 {
        1.5
    } else {
        1.0
    }
}

fn format_own_identity_phone(jid: &str) -> Option<String> {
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

fn snap_chat_to_bottom() -> Task<Message> {
    // With `.anchor_bottom()` (Anchor::End), RelativeOffset::START (y = 0.0)
    // maps to offset 0 from the bottom edge (i.e., the newest messages).
    iced::widget::operation::snap_to(chat_scroll_id(), scrollable::RelativeOffset::START)
}

static EVENT_RX: Mutex<Option<mpsc::UnboundedReceiver<WaEvent>>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatFilter {
    All,
    Unread,
    Favorites,
    Groups,
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerTab {
    Emojis,
    Stickers,
}

#[derive(Debug, Clone)]
enum ForwardSource {
    ChatMessages {
        source_chat_jid: String,
        message_ids: Vec<String>,
    },
    ChannelPost {
        channel_jid: String,
        post_id: String,
    },
}

#[derive(Debug, Clone)]
struct ForwardModalState {
    source: ForwardSource,
    item_count: usize,
    search: String,
    selected_targets: HashSet<String>,
}

#[derive(Debug, Clone)]
enum ChatConfirmAction {
    Block { jid: String, name: String },
    Clear { jid: String, name: String },
    Delete { jid: String, name: String },
}

#[derive(Debug, Clone)]
struct DeleteModalState {
    chat_jid: String,
    message_ids: Vec<String>,
    can_delete_for_everyone: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoTab {
    Members,
    Media,
    Links,
    Documents,
}

#[derive(Debug, Clone)]
struct MessageInfoState {
    chat_jid: String,
    message_id: String,
    receipts: Vec<MessageReceiptEntry>,
}

#[derive(Debug, Clone)]
struct CreatePollModalState {
    question: String,
    options: Vec<String>,
    allow_multiple: bool,
}

#[derive(Debug, Clone)]
struct ChatContextMenuState {
    chat_jid: String,
}

#[derive(Debug, Clone)]
enum RightPanel {
    MessageInfo(MessageInfoState),
    ContactProfile {
        data: ContactProfileData,
        common_gid: Option<String>,
        tab: InfoTab,
        loading: bool,
    },
    GroupInfo {
        data: GroupInfoData,
        tab: InfoTab,
        loading: bool,
    },
    StarredMessages {
        items: Vec<ChatMessage>,
    },
    MyProfile,
    #[allow(dead_code)]
    Settings,
}

#[derive(Debug, Clone)]
struct PhotoLightboxState {
    jid: String,
    title: String,
    is_group: bool,
    full_path: Option<String>,
    loading: bool,
}

#[derive(Debug, Clone)]
struct MediaLightboxState {
    local_path: String,
    caption: Option<String>,
    file_name: String,
    handle: image::Handle,
    gallery: Vec<(String, Option<String>, String)>,
    gallery_idx: usize,
    zoom: f32,
}

struct AnimatedStickerState {
    frames: Vec<(image::Handle, u64)>,
    current_frame: usize,
    elapsed_ms: u64,
}

struct AudioModalState {
    chat_jid: String,
    message_id: String,
    player: AudioPlayer,
    speed: f32,
}

struct VideoModalState {
    player: VideoPlayer,
    current_frame: Option<image::Handle>,
    caption: Option<String>,
    local_path: String,
    file_name: String,
    is_gif: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendPreviewKind {
    Image,
    Video,
    Sticker,
    Document,
}

#[derive(Debug, Clone)]
struct SendPreviewState {
    kind: SendPreviewKind,
    file_path: String,
    file_name: String,
    file_size: u64,
    caption: String,
    gif_playback: bool,
    preview_handle: Option<image::Handle>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Wa(WaEvent),
    SelectChat(String),
    CloseChat,
    SetFilter(ChatFilter),
    SendMessage,
    SearchChanged(String),
    ToggleNewChat,
    NewChatPhoneChanged(String),
    SubmitNewChat,
    ToggleSidebarMenu,
    ToggleChatHeaderMenu,
    ToggleAttachMenu,
    ToggleChatSearch,
    ChatSearchChanged(String),
    ToggleMessageMenu(String),
    CloseOverlays,
    KeyEscape,
    KeySpace,
    CopyText(String),
    OpenMessageInfo(String),
    OpenContactProfile {
        jid: String,
        common_gid: Option<String>,
    },
    OpenGroupInfo(String),
    SetInfoTab(InfoTab),
    BackRightPanel,
    CloseRightPanel,
    OpenPhotoLightbox {
        jid: String,
        title: String,
        is_group: bool,
        common_gid: Option<String>,
    },
    ClosePhotoLightbox,
    OpenMediaLightbox {
        local_path: String,
        caption: Option<String>,
        file_name: String,
    },
    CloseMediaLightbox,
    SaveMediaAs {
        source_path: String,
        file_name: String,
    },
    MediaSaved(Option<Result<String, String>>),
    DownloadMedia(String),
    DownloadMediaInChat {
        chat_jid: String,
        message_id: String,
    },
    RequestOldMedia(String),
    FetchOlderHistory,
    StickerTick,
    AnimatedStickerLoaded {
        path: String,
        frames: Result<Vec<AnimatedFrame>, String>,
    },
    MediaHandlesDecoded(Vec<(String, Result<(u32, u32, Vec<u8>), String>)>),
    OpenVideoModal {
        local_path: String,
        caption: Option<String>,
        is_gif: bool,
    },
    CloseVideoModal,
    VideoTick,
    VideoTogglePlay,
    VideoSeek(f64),
    VideoToggleMute,
    VideoVolumeChanged(f32),
    PickMediaFile {
        sticker: bool,
    },
    MediaFilePicked {
        sticker: bool,
        path: Option<String>,
    },
    PickDocumentFile,
    DocumentFilePicked(Option<String>),
    OpenDocumentFile(String),
    SendPreviewCaptionChanged(String),
    SendPreviewToggleGif(bool),
    ConfirmSendPreview,
    CancelSendPreview,
    AudioTogglePlay {
        message_id: String,
        local_path: String,
        duration_secs: Option<u32>,
        from_me: bool,
        sender_jid: String,
    },
    AudioSeek {
        message_id: String,
        local_path: String,
        duration_secs: Option<u32>,
        fraction: f64,
    },
    AudioCycleSpeed {
        message_id: String,
    },
    AudioTick,
    StartVoiceRecording,
    CancelVoiceRecording,
    FinishVoiceRecording,
    ToggleReaction {
        message_id: String,
        emoji: String,
    },
    StartEdit(String),
    CancelEdit,
    CheckClipboardImagePaste,
    ClipboardImageReady(Option<String>),
    FileDragHovered,
    FileDragLeft,
    FileDropped(String),
    WindowFocused(bool),
    ToggleNotificationSound,
    PresenceTick,
    OpenDmFromProfile(String),
    StartReply(String),
    CancelReply,
    EnterSelectionMode(Option<String>),
    ExitSelectionMode,
    ToggleMessageSelected(String),
    OpenForwardForMessage(String),
    OpenForwardForSelected,
    ForwardSearchChanged(String),
    ToggleForwardTarget(String),
    ConfirmForward,
    CancelForward,
    OpenDeleteForMessage(String),
    OpenDeleteForSelected,
    ConfirmDeleteForMe,
    ConfirmDeleteForEveryone,
    CancelDelete,
    Reconnect,
    Logout,
    DismissBanner,
    // Bloco 1: Composer, Picker, Links, Mentions, Navigation
    DraftEditorAction(text_editor::Action),
    TogglePickerTray,
    SetPickerTab(PickerTab),
    SetEmojiCategory(usize),
    InsertEmoji(&'static str),
    SendRecentSticker(String),
    OpenUrl(String),
    LinkPreviewLoaded {
        url: String,
        data: Option<LinkPreviewData>,
    },
    InsertMention {
        display_name: String,
    },
    DismissMentionPopup,
    JumpToMessage(String),
    ClearMessageHighlight(u64),
    ChatScrolled(scrollable::Viewport),
    ScrollChatToBottom,
    // Bloco 2: Sidebar actions, Starred, Pinned, Polls, Contact/Location cards
    OpenChatContextMenu(String),
    TogglePinChat(String),
    ToggleMuteChat(String),
    ToggleArchiveChat(String),
    ToggleFavoriteChat(String),
    ToggleUnreadChat(String),
    RequestBlockChat(String),
    UnblockChat(String),
    RequestClearChat(String),
    RequestDeleteChat(String),
    ConfirmChatAction,
    CancelChatAction,
    ChatSearchPrev,
    ChatSearchNext,
    LightboxPrev,
    LightboxNext,
    LightboxToggleZoom,
    LightboxZoomOut,
    KeyCtrlF,
    KeyCtrlK,
    KeyUp,
    KeyLeft,
    KeyRight,
    EmojiSearchChanged(String),
    ToggleGroupMemberMenu(String),
    OpenMyProfile,
    OpenStatusFromProfile,
    StatusTick,
    StatusTogglePause,
    StatusToggleMute,
    StatusReplyChanged(String),
    StatusSendReply,
    StatusReact(String),
    ChannelReactPost {
        channel_jid: String,
        server_id: i64,
        post_id: String,
        emoji: String,
    },
    OpenForwardChannelPost {
        channel_jid: String,
        post_id: String,
    },
    ToggleStarMessage(String),
    TogglePinMessage(String),
    UnpinCurrentMessage,
    OpenStarredMessagesDrawer,
    OpenMessageFromStarred {
        chat_jid: String,
        message_id: String,
    },
    OpenCreatePollModal,
    CloseCreatePollModal,
    PollQuestionChanged(String),
    PollOptionChanged(usize, String),
    AddPollOption,
    RemovePollOption(usize),
    TogglePollAllowMultiple(bool),
    SubmitCreatePoll,
    VotePollOption {
        message_id: String,
        option_name: String,
    },
    StartChatFromContactCard(String),
    // Bloco 3: Settings & Group Management
    OpenSettingsPanel,
    SetThemeLight(bool),
    ToggleWallpaper(bool),
    SetFontScale(f32),
    ToggleNotificationsEnabled(bool),
    ToggleSoundEnabled(bool),
    ClearMediaCache,
    MediaCacheCleared(Result<u64, String>),
    StartEditGroupSubject(String),
    GroupSubjectInputChanged(String),
    SaveGroupSubject,
    CancelEditGroupSubject,
    StartEditGroupDescription(String),
    GroupDescriptionInputChanged(String),
    SaveGroupDescription,
    CancelEditGroupDescription,
    RequestGroupInviteLink(String),
    GroupMemberQuickAction {
        group_jid: String,
        participant_jid: String,
        action: GroupMemberAction,
    },
    RequestLeaveGroup(String),
    CancelLeaveGroup,
    ConfirmLeaveGroup(String),
    DismissToast(u64),
    // Left Rail & WhatsApp Desktop Tabs
    SelectRailSection(RailSection),
    CallsSearchChanged(String),
    SelectCallEntry(String),
    OpenNewCallModal {
        is_video: bool,
    },
    CloseNewCallModal,
    NewCallPhoneChanged(String),
    ToggleNewCallVideo(bool),
    SubmitNewCall,
    StartCallWith {
        peer_jid: String,
        is_video: bool,
    },
    CreateCallLink {
        is_video: bool,
    },
    DismissIncomingCall,
    ChatFromCall(String),
    OpenStatusGroup(String),
    CloseStatusViewer,
    StatusViewerNext,
    StatusViewerPrev,
    OpenTextStatusComposer,
    PickStatusMedia,
    StatusMediaPicked(Option<String>),
    StatusComposerTextChanged(String),
    StatusComposerBgSelected(u32),
    CloseStatusComposer,
    SubmitStatusComposer,
    ChannelsSearchChanged(String),
    SelectChannel(String),
    OpenFollowChannelModal,
    CloseFollowChannelModal,
    FollowChannelInputChanged(String),
    SubmitFollowChannel,
    ToggleChannelMute {
        channel_jid: String,
        muted: bool,
    },
    LeaveChannel(String),
    SelectCommunity(String),
    OpenCreateCommunityModal,
    CloseCreateCommunityModal,
    CommunityNameChanged(String),
    CommunityDescriptionChanged(String),
    SubmitCreateCommunity,
    JoinCommunitySubgroup {
        community_jid: String,
        subgroup_jid: String,
    },
    OpenChatFromCommunity(String),
}

pub struct App {
    status: ConnectionStatus,
    qr_data: Option<qr_code::Data>,
    chats: Vec<Chat>,
    avatar_handles: HashMap<String, (String, image::Handle)>,
    sender_avatars: HashMap<String, (String, image::Handle)>,
    media_handles: HashMap<String, image::Handle>,
    loading_media_handles: HashSet<String>,
    failed_media_handles: HashSet<String>,
    animated_stickers: HashMap<String, AnimatedStickerState>,
    loading_animated_stickers: HashSet<String>,
    failed_animated_stickers: HashSet<String>,
    auto_requested_media: HashSet<String>,
    loading_older_history: HashSet<String>,
    messages_by_chat: HashMap<String, Vec<ChatMessage>>,
    selected_chat: Option<String>,
    filter: ChatFilter,
    draft: String,
    draft_editor: text_editor::Content,
    search: String,
    show_new_chat: bool,
    new_chat_phone: String,
    sidebar_menu_open: bool,
    chat_header_menu_open: bool,
    attach_menu_open: bool,
    chat_context_menu: Option<ChatContextMenuState>,
    show_chat_search: bool,
    chat_search_query: String,
    chat_search_match_idx: usize,
    open_message_menu: Option<String>,
    chat_confirm_modal: Option<ChatConfirmAction>,
    open_group_member_menu: Option<String>,
    selection_mode: bool,
    selected_messages: HashSet<String>,
    replying_to: Option<ReplyTarget>,
    forward_modal: Option<ForwardModalState>,
    delete_modal: Option<DeleteModalState>,
    create_poll_modal: Option<CreatePollModalState>,
    send_preview: Option<SendPreviewState>,
    video_modal: Option<VideoModalState>,
    audio_player: Option<AudioModalState>,
    played_audio_ids: HashSet<String>,
    voice_recorder: Option<VoiceRecorder>,
    editing_target: Option<(String, String)>,
    presences: HashMap<String, ChatPresenceStatus>,
    typing_expiry: HashMap<String, Instant>,
    last_composing_sent: HashMap<String, Instant>,
    is_dragging_file: bool,
    window_focused: bool,
    notifications_sound_enabled: bool,
    settings: AppSettings,
    media_cache_bytes: u64,
    picker_open: bool,
    picker_tab: PickerTab,
    emoji_category_idx: usize,
    emoji_search_query: String,
    recent_stickers: Vec<RecentStickerItem>,
    link_previews: HashMap<String, LinkPreviewData>,
    fetching_link_previews: HashSet<String>,
    group_mention_participants: Vec<(String, String)>,
    mention_query: Option<(usize, String)>,
    mention_dismissed_for: Option<String>,
    highlighted_message_id: Option<String>,
    highlight_seq: u64,
    chat_scrolled_up: bool,
    unread_below_count: usize,
    editing_group_subject: Option<String>,
    editing_group_description: Option<String>,
    confirm_leave_group_jid: Option<String>,
    toast_seq: u64,
    toast_message: Option<String>,
    right_panel: Option<RightPanel>,
    previous_right_panel: Option<RightPanel>,
    photo_lightbox: Option<PhotoLightboxState>,
    media_lightbox: Option<MediaLightboxState>,
    full_photo_handles: HashMap<String, (String, image::Handle)>,
    rail_section: RailSection,
    call_logs: Vec<CallLogEntry>,
    calls_search: String,
    selected_call_id: Option<String>,
    new_call_modal: Option<NewCallModalState>,
    incoming_call: Option<IncomingCallBanner>,
    last_call_link: Option<String>,
    status_groups: Vec<StatusContactGroup>,
    status_viewer: Option<StatusViewerState>,
    status_composer: Option<StatusComposerState>,
    status_muted: bool,
    auto_requested_status_media: HashSet<String>,
    channels: Vec<ChannelSummary>,
    channels_search: String,
    selected_channel_jid: Option<String>,
    channel_posts: HashMap<String, Vec<ChannelPost>>,
    loading_channel_posts: HashSet<String>,
    requested_channel_media: HashSet<String>,
    follow_channel_modal: Option<FollowChannelModalState>,
    communities: Vec<CommunitySummary>,
    selected_community_jid: Option<String>,
    create_community_modal: Option<CreateCommunityModalState>,
    extra_avatar_handles: HashMap<String, (String, image::Handle)>,
    banner: Option<(String, bool)>, // (texto, is_error)
    cmd_tx: mpsc::UnboundedSender<WaCommand>,
    storage: Option<Arc<Mutex<AppStorage>>>,
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let storage = AppStorage::open(MESSAGES_DB_PATH)
            .ok()
            .map(|s| Arc::new(Mutex::new(s)));
        let initial_chats = storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .and_then(|s| {
                let _ = s.backfill_push_names_from_messages();
                let _ = s.resolve_and_refresh_all_chat_names();
                let _ = s.repair_and_backfill_receipt_statuses();
                s.load_chats().ok()
            })
            .unwrap_or_default();

        let now_ts = Utc::now().timestamp();
        let (initial_calls, initial_statuses, initial_channels, initial_communities) = storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .map(|s| {
                (
                    s.load_call_logs(200).unwrap_or_default(),
                    s.load_active_status_groups(now_ts).unwrap_or_default(),
                    s.load_channels().unwrap_or_default(),
                    s.load_communities().unwrap_or_default(),
                )
            })
            .unwrap_or_default();

        let initial_settings = storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .map(|s| s.load_app_settings())
            .unwrap_or_default();
        let initial_cache_bytes = link_preview::cache_dir_size_bytes(Path::new("media_cache"))
            + link_preview::cache_dir_size_bytes(Path::new("avatars_cache"));

        let (cmd_tx, evt_rx) = wa::spawn_worker(storage.clone());
        if let Ok(mut slot) = EVENT_RX.lock() {
            *slot = Some(evt_rx);
        }

        let mut app = Self {
            status: ConnectionStatus::Connecting,
            qr_data: None,
            chats: initial_chats,
            avatar_handles: HashMap::new(),
            sender_avatars: HashMap::new(),
            media_handles: HashMap::new(),
            loading_media_handles: HashSet::new(),
            failed_media_handles: HashSet::new(),
            animated_stickers: HashMap::new(),
            loading_animated_stickers: HashSet::new(),
            failed_animated_stickers: HashSet::new(),
            auto_requested_media: HashSet::new(),
            loading_older_history: HashSet::new(),
            messages_by_chat: HashMap::new(),
            selected_chat: None,
            filter: ChatFilter::All,
            draft: String::new(),
            draft_editor: text_editor::Content::new(),
            search: String::new(),
            show_new_chat: false,
            new_chat_phone: String::new(),
            sidebar_menu_open: false,
            chat_header_menu_open: false,
            attach_menu_open: false,
            chat_context_menu: None,
            show_chat_search: false,
            chat_search_query: String::new(),
            chat_search_match_idx: 0,
            open_message_menu: None,
            chat_confirm_modal: None,
            open_group_member_menu: None,
            selection_mode: false,
            selected_messages: HashSet::new(),
            replying_to: None,
            forward_modal: None,
            delete_modal: None,
            create_poll_modal: None,
            send_preview: None,
            video_modal: None,
            audio_player: None,
            played_audio_ids: HashSet::new(),
            voice_recorder: None,
            editing_target: None,
            presences: HashMap::new(),
            typing_expiry: HashMap::new(),
            last_composing_sent: HashMap::new(),
            is_dragging_file: false,
            window_focused: true,
            notifications_sound_enabled: initial_settings.sound_enabled,
            settings: initial_settings,
            media_cache_bytes: initial_cache_bytes,
            picker_open: false,
            picker_tab: PickerTab::Emojis,
            emoji_category_idx: 0,
            emoji_search_query: String::new(),
            recent_stickers: Vec::new(),
            link_previews: HashMap::new(),
            fetching_link_previews: HashSet::new(),
            group_mention_participants: Vec::new(),
            mention_query: None,
            mention_dismissed_for: None,
            highlighted_message_id: None,
            highlight_seq: 0,
            chat_scrolled_up: false,
            unread_below_count: 0,
            editing_group_subject: None,
            editing_group_description: None,
            confirm_leave_group_jid: None,
            toast_seq: 0,
            toast_message: None,
            right_panel: None,
            previous_right_panel: None,
            photo_lightbox: None,
            media_lightbox: None,
            full_photo_handles: HashMap::new(),
            rail_section: RailSection::Chats,
            call_logs: initial_calls,
            calls_search: String::new(),
            selected_call_id: None,
            new_call_modal: None,
            incoming_call: None,
            last_call_link: None,
            status_groups: initial_statuses,
            status_viewer: None,
            status_composer: None,
            status_muted: true,
            auto_requested_status_media: HashSet::new(),
            channels: initial_channels,
            channels_search: String::new(),
            selected_channel_jid: None,
            channel_posts: HashMap::new(),
            loading_channel_posts: HashSet::new(),
            requested_channel_media: HashSet::new(),
            follow_channel_modal: None,
            communities: initial_communities,
            selected_community_jid: None,
            create_community_modal: None,
            extra_avatar_handles: HashMap::new(),
            banner: None,
            cmd_tx,
            storage,
        };
        app.refresh_avatar_handles();
        app.sync_extra_avatar_handles();

        (app, Task::none())
    }

    fn palette(&self) -> UiPalette {
        if self.settings.theme_light {
            UiPalette::light()
        } else {
            UiPalette::dark()
        }
    }

    fn persist_settings(&self) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
            let _ = store.save_app_settings(&self.settings);
        }
    }

    fn show_toast(&mut self, msg: String) -> Task<Message> {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.toast_message = Some(msg);
        Task::perform(
            async move {
                tokio::time::sleep(Duration::from_secs(3)).await;
                seq
            },
            Message::DismissToast,
        )
    }

    fn set_draft_text(&mut self, text: &str) {
        self.draft = text.to_string();
        self.draft_editor = text_editor::Content::with_text(text);
        self.draft_editor.perform(text_editor::Action::Move(
            text_editor::Motion::DocumentEnd,
        ));
    }

    pub fn title(&self) -> String {
        match &self.status {
            ConnectionStatus::Connected => "WhatsApp Rustlevin".to_string(),
            ConnectionStatus::AwaitingQr => "WhatsApp Rustlevin — Escaneie o QR Code".to_string(),
            ConnectionStatus::Connecting => "WhatsApp Rustlevin — Conectando...".to_string(),
            ConnectionStatus::Disconnected(_) => "WhatsApp Rustlevin — Desconectado".to_string(),
            ConnectionStatus::LoggedOut => "WhatsApp Rustlevin — Sessão encerrada".to_string(),
        }
    }

    pub fn theme(&self) -> Theme {
        if self.settings.theme_light {
            Theme::Light
        } else {
            Theme::Dark
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run(wa_event_stream).map(Message::Wa),
            event::listen_with(|evt, status, _id| match evt {
                IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    match &key {
                        keyboard::Key::Named(Named::Escape) => Some(Message::KeyEscape),
                        keyboard::Key::Named(Named::Space)
                            if status == event::Status::Ignored =>
                        {
                            Some(Message::KeySpace)
                        }
                        keyboard::Key::Named(Named::ArrowUp)
                            if status == event::Status::Ignored =>
                        {
                            Some(Message::KeyUp)
                        }
                        keyboard::Key::Named(Named::ArrowLeft)
                            if status == event::Status::Ignored =>
                        {
                            Some(Message::KeyLeft)
                        }
                        keyboard::Key::Named(Named::ArrowRight)
                            if status == event::Status::Ignored =>
                        {
                            Some(Message::KeyRight)
                        }
                        keyboard::Key::Character(c)
                            if modifiers.control() && c.as_str().eq_ignore_ascii_case("v") =>
                        {
                            Some(Message::CheckClipboardImagePaste)
                        }
                        keyboard::Key::Character(c)
                            if modifiers.control() && c.as_str().eq_ignore_ascii_case("f") =>
                        {
                            Some(Message::KeyCtrlF)
                        }
                        keyboard::Key::Character(c)
                            if modifiers.control() && c.as_str().eq_ignore_ascii_case("k") =>
                        {
                            Some(Message::KeyCtrlK)
                        }
                        _ => None,
                    }
                }
                IcedEvent::Window(window::Event::FileHovered(_)) => Some(Message::FileDragHovered),
                IcedEvent::Window(window::Event::FilesHoveredLeft) => Some(Message::FileDragLeft),
                IcedEvent::Window(window::Event::FileDropped(path)) => {
                    Some(Message::FileDropped(path.to_string_lossy().to_string()))
                }
                IcedEvent::Window(window::Event::Focused) => Some(Message::WindowFocused(true)),
                IcedEvent::Window(window::Event::Unfocused) => Some(Message::WindowFocused(false)),
                _ => None,
            }),
        ];

        // CPU hygiene: only tick animated stickers when focused on visible bottom chat
        // without fullscreen overlays.
        if self.window_focused
            && matches!(self.rail_section, RailSection::Chats | RailSection::Archived)
            && !self.chat_scrolled_up
            && self.video_modal.is_none()
            && self.status_viewer.is_none()
            && self.active_chat_has_animated_sticker()
        {
            subs.push(
                iced::time::every(Duration::from_millis(STICKER_TICK_MS))
                    .map(|_| Message::StickerTick),
            );
        }

        if self.video_modal.is_some() {
            subs.push(
                iced::time::every(Duration::from_millis(VIDEO_TICK_MS))
                    .map(|_| Message::VideoTick),
            );
        }

        let status_ticking = self
            .status_viewer
            .as_ref()
            .is_some_and(|v| !v.paused && v.reply_text.is_empty());
        if status_ticking {
            subs.push(
                iced::time::every(Duration::from_millis(STATUS_TICK_MS))
                    .map(|_| Message::StatusTick),
            );
        }

        let audio_playing = self
            .audio_player
            .as_ref()
            .is_some_and(|a| a.player.is_playing());
        if audio_playing || self.voice_recorder.is_some() {
            subs.push(
                iced::time::every(Duration::from_millis(AUDIO_TICK_MS))
                    .map(|_| Message::AudioTick),
            );
        }

        if !self.typing_expiry.is_empty() {
            subs.push(
                iced::time::every(Duration::from_millis(PRESENCE_TICK_MS))
                    .map(|_| Message::PresenceTick),
            );
        }

        Subscription::batch(subs)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Wa(event) => return self.handle_wa_event(event),
            Message::SelectChat(jid) => {
                let already_selected = self.selected_chat.as_deref() == Some(jid.as_str());
                let had_unread = self
                    .chats
                    .iter()
                    .find(|c| c.jid == jid)
                    .map(|c| c.unread_count > 0)
                    .unwrap_or(false);
                if already_selected {
                    if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                        self.rail_section = section_for_chat_filter(self.filter);
                    }
                    if had_unread {
                        if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                            chat.unread_count = 0;
                        }
                        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                            let _ = store.mark_chat_read(&jid);
                        }
                        let _ = self.cmd_tx.send(WaCommand::MarkChatRead {
                            chat_jid: jid.clone(),
                        });
                    }
                    self.clear_chat_transient_ui();
                    self.chat_scrolled_up = false;
                    self.unread_below_count = 0;
                    return snap_chat_to_bottom();
                }
                if let Some(prev) = self.selected_chat.clone()
                    && prev != jid
                    && self.last_composing_sent.remove(&prev).is_some()
                {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid: prev,
                        state: ChatActivityKind::Paused,
                    });
                }
                self.selected_chat = Some(jid.clone());
                if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                    self.rail_section = section_for_chat_filter(self.filter);
                }
                self.load_messages_for(&jid);
                self.prune_media_handles_for_active_chat();
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                    chat.unread_count = 0;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                    let _ = store.mark_chat_read(&jid);
                }
                if had_unread {
                    let _ = self.cmd_tx.send(WaCommand::MarkChatRead {
                        chat_jid: jid.clone(),
                    });
                }
                self.clear_chat_transient_ui();
                if matches!(self.banner, Some((_, false))) {
                    self.banner = None;
                }
                if jid.ends_with("@g.us") {
                    self.group_mention_participants = self
                        .storage
                        .as_ref()
                        .and_then(|s| s.lock().ok())
                        .and_then(|s| s.list_group_participants_for_mentions(&jid).ok())
                        .unwrap_or_default();
                    let _ = self.cmd_tx.send(WaCommand::FetchGroupAvatars { chat_jid: jid });
                } else {
                    self.group_mention_participants.clear();
                    if !jid.ends_with("@newsletter") && jid != "status@broadcast" {
                        let _ = self.cmd_tx.send(WaCommand::SubscribePresence { jid });
                    }
                }
                self.chat_scrolled_up = false;
                self.unread_below_count = 0;
                self.maybe_auto_download_active_chat();
                return Task::batch([
                    self.queue_media_decodes_for_active_chat(),
                    self.queue_animated_stickers_for_active_chat(),
                    self.queue_link_previews_for_active_chat(),
                    snap_chat_to_bottom(),
                ]);
            }
            Message::CloseChat => {
                if let Some(prev) = self.selected_chat.take()
                    && self.last_composing_sent.remove(&prev).is_some()
                {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid: prev,
                        state: ChatActivityKind::Paused,
                    });
                }
                self.clear_chat_transient_ui();
            }
            Message::SetFilter(filter) => {
                self.filter = filter;
                self.rail_section = section_for_chat_filter(filter);
                self.sidebar_menu_open = false;
            }
            Message::DraftEditorAction(action) => {
                let is_edit = action.is_edit();
                self.draft_editor.perform(action);
                if is_edit {
                    let new_text = self.draft_editor.text();
                    // text_editor::Content::text() ends with trailing '\n' in some versions; strip only final single line ending added by buffer
                    let trimmed_buf = new_text
                        .strip_suffix("\r\n")
                        .or_else(|| new_text.strip_suffix('\n'))
                        .unwrap_or(&new_text);
                    self.draft = trimmed_buf.to_string();
                    self.update_mention_query();
                    self.send_composing_if_needed();
                } else {
                    self.update_mention_query();
                }
            }
            Message::SendMessage => {
                let text = self.draft.trim().to_string();
                self.mention_query = None;
                self.mention_dismissed_for = None;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    if let Some((message_id, original_body)) = self.editing_target.take() {
                        if !text.is_empty() && text != original_body.trim() {
                            let _ = self.cmd_tx.send(WaCommand::EditMessage {
                                chat_jid: chat_jid.clone(),
                                message_id,
                                new_text: text,
                            });
                        }
                        self.set_draft_text("");
                        if self.last_composing_sent.remove(&chat_jid).is_some() {
                            let _ = self.cmd_tx.send(WaCommand::SendChatState {
                                chat_jid,
                                state: ChatActivityKind::Paused,
                            });
                        }
                    } else if !text.is_empty() {
                        let reply_to = self.replying_to.take();
                        let _ = self.cmd_tx.send(WaCommand::SendText {
                            chat_jid: chat_jid.clone(),
                            text,
                            reply_to,
                        });
                        self.set_draft_text("");
                        if self.last_composing_sent.remove(&chat_jid).is_some() {
                            let _ = self.cmd_tx.send(WaCommand::SendChatState {
                                chat_jid,
                                state: ChatActivityKind::Paused,
                            });
                        }
                        self.chat_scrolled_up = false;
                        self.unread_below_count = 0;
                        return snap_chat_to_bottom();
                    }
                }
            }
            Message::SearchChanged(value) => {
                self.search = value;
            }
            Message::ToggleNewChat => {
                self.show_new_chat = !self.show_new_chat;
                self.sidebar_menu_open = false;
                if !self.show_new_chat {
                    self.new_chat_phone.clear();
                }
            }
            Message::NewChatPhoneChanged(value) => {
                self.new_chat_phone = value;
            }
            Message::SubmitNewChat => {
                let phone = self.new_chat_phone.trim().to_string();
                if !phone.is_empty() {
                    let _ = self.cmd_tx.send(WaCommand::StartNewChat { phone });
                    self.new_chat_phone.clear();
                    self.show_new_chat = false;
                }
            }
            Message::ToggleSidebarMenu => {
                self.sidebar_menu_open = !self.sidebar_menu_open;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                self.open_message_menu = None;
            }
            Message::ToggleChatHeaderMenu => {
                self.chat_header_menu_open = !self.chat_header_menu_open;
                self.sidebar_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                self.open_message_menu = None;
            }
            Message::ToggleAttachMenu => {
                self.attach_menu_open = !self.attach_menu_open;
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                self.open_message_menu = None;
            }
            Message::ToggleChatSearch => {
                self.show_chat_search = !self.show_chat_search;
                self.chat_header_menu_open = false;
                if self.show_chat_search {
                    return iced::widget::operation::focus(chat_search_id());
                } else {
                    self.chat_search_query.clear();
                    self.chat_search_match_idx = 0;
                    self.highlighted_message_id = None;
                }
            }
            Message::ChatSearchChanged(value) => {
                self.chat_search_query = value;
                self.chat_search_match_idx = 0;
                if !self.chat_search_query.trim().is_empty() {
                    return self.jump_to_chat_search_match();
                } else {
                    self.highlighted_message_id = None;
                }
            }
            Message::ChatSearchPrev => {
                let total = self
                    .selected_chat
                    .as_deref()
                    .and_then(|j| self.messages_by_chat.get(j))
                    .map(|msgs| in_chat_search_matches(msgs, &self.chat_search_query).len())
                    .unwrap_or(0);
                if total > 0 {
                    self.chat_search_match_idx = if self.chat_search_match_idx == 0 {
                        total - 1
                    } else {
                        self.chat_search_match_idx - 1
                    };
                    return self.jump_to_chat_search_match();
                }
            }
            Message::ChatSearchNext => {
                let total = self
                    .selected_chat
                    .as_deref()
                    .and_then(|j| self.messages_by_chat.get(j))
                    .map(|msgs| in_chat_search_matches(msgs, &self.chat_search_query).len())
                    .unwrap_or(0);
                if total > 0 {
                    self.chat_search_match_idx = (self.chat_search_match_idx + 1) % total;
                    return self.jump_to_chat_search_match();
                }
            }
            Message::ToggleMessageMenu(msg_id) => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                if self.open_message_menu.as_deref() == Some(msg_id.as_str()) {
                    self.open_message_menu = None;
                } else {
                    self.open_message_menu = Some(msg_id);
                }
            }
            Message::CloseOverlays => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                self.open_message_menu = None;
            }
            Message::KeyEscape => {
                if let Some(mut modal) = self.video_modal.take() {
                    modal.player.stop();
                } else if self.status_composer.take().is_some() {
                } else if let Some(mut viewer) = self.status_viewer.take() {
                    viewer.stop_video();
                } else if self.follow_channel_modal.take().is_some() {
                } else if self.create_community_modal.take().is_some() {
                } else if self.new_call_modal.take().is_some() {
                } else if self.media_lightbox.take().is_some() {
                } else if self.photo_lightbox.take().is_some() {
                } else if self.create_poll_modal.take().is_some() {
                } else if self.send_preview.take().is_some() {
                } else if self.forward_modal.take().is_some() {
                } else if self.delete_modal.take().is_some() {
                } else if self.chat_confirm_modal.take().is_some() {
                } else if self.confirm_leave_group_jid.take().is_some() {
                } else if self.open_group_member_menu.take().is_some() {
                } else if let Some(rec) = self.voice_recorder.take() {
                    rec.cancel();
                    if let Some(chat_jid) = self.selected_chat.clone() {
                        let _ = self.cmd_tx.send(WaCommand::SendChatState {
                            chat_jid,
                            state: ChatActivityKind::Paused,
                        });
                    }
                } else if self.editing_target.take().is_some() {
                    self.set_draft_text("");
                } else if self.mention_query.is_some() {
                    if let Some((_, q)) = self.mention_query.take() {
                        self.mention_dismissed_for = Some(q);
                    }
                } else if self.picker_open
                    || self.attach_menu_open
                    || self.sidebar_menu_open
                    || self.chat_header_menu_open
                    || self.chat_context_menu.is_some()
                    || self.open_message_menu.is_some()
                {
                    self.picker_open = false;
                    self.attach_menu_open = false;
                    self.sidebar_menu_open = false;
                    self.chat_header_menu_open = false;
                    self.chat_context_menu = None;
                    self.open_message_menu = None;
                } else if self.show_chat_search {
                    self.show_chat_search = false;
                    self.chat_search_query.clear();
                    self.chat_search_match_idx = 0;
                    self.highlighted_message_id = None;
                } else if self.show_new_chat {
                    self.show_new_chat = false;
                    self.new_chat_phone.clear();
                }
            }
            Message::KeySpace => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.toggle_play();
                } else if self.status_viewer.is_some() {
                    return self.update(Message::StatusTogglePause);
                }
            }
            Message::KeyCtrlF => {
                if self.selected_chat.is_some()
                    && matches!(self.rail_section, RailSection::Chats | RailSection::Archived)
                {
                    return self.update(Message::ToggleChatSearch);
                }
            }
            Message::KeyCtrlK => {
                if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                    self.rail_section = RailSection::Chats;
                }
                return iced::widget::operation::focus(sidebar_search_id());
            }
            Message::KeyUp => {
                if self.status_viewer.is_none()
                    && self.media_lightbox.is_none()
                    && self.video_modal.is_none()
                    && self.draft.trim().is_empty()
                    && self.editing_target.is_none()
                    && matches!(self.rail_section, RailSection::Chats | RailSection::Archived)
                {
                    let now_ts = Utc::now().timestamp();
                    let editable_id = self
                        .selected_chat
                        .as_deref()
                        .and_then(|jid| self.messages_by_chat.get(jid))
                        .and_then(|list| {
                            list.iter()
                                .rev()
                                .find(|m| can_edit_message(m, now_ts))
                                .map(|m| m.id.clone())
                        });
                    if let Some(msg_id) = editable_id {
                        return self.update(Message::StartEdit(msg_id));
                    }
                }
            }
            Message::KeyLeft => {
                if self.media_lightbox.is_some() {
                    return self.update(Message::LightboxPrev);
                } else if self.status_viewer.is_some() {
                    return self.update(Message::StatusViewerPrev);
                }
            }
            Message::KeyRight => {
                if self.media_lightbox.is_some() {
                    return self.update(Message::LightboxNext);
                } else if self.status_viewer.is_some() {
                    return self.update(Message::StatusViewerNext);
                }
            }
            Message::CopyText(value) => {
                self.open_message_menu = None;
                self.banner = Some(("Copiado para a área de transferência.".to_string(), false));
                return iced::clipboard::write(value);
            }
            Message::OpenMessageInfo(msg_id) => {
                self.open_message_menu = None;
                self.chat_header_menu_open = false;
                self.sidebar_menu_open = false;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let receipts = self
                        .storage
                        .as_ref()
                        .and_then(|s| s.lock().ok())
                        .and_then(|s| s.load_message_receipts(&msg_id).ok())
                        .unwrap_or_default();
                    self.previous_right_panel = None;
                    self.right_panel = Some(RightPanel::MessageInfo(MessageInfoState {
                        chat_jid,
                        message_id: msg_id,
                        receipts,
                    }));
                }
            }
            Message::OpenContactProfile { jid, common_gid } => {
                self.open_message_menu = None;
                self.chat_header_menu_open = false;
                self.sidebar_menu_open = false;
                if jid.ends_with("@g.us") {
                    return self.update(Message::OpenGroupInfo(jid));
                }
                if let Some(cur) = self.right_panel.take() {
                    let keep_prev = match &cur {
                        RightPanel::ContactProfile { data, .. } if data.jid == jid => false,
                        _ => true,
                    };
                    if keep_prev {
                        self.previous_right_panel = Some(cur);
                    }
                }
                let data = self
                    .storage
                    .as_ref()
                    .and_then(|s| s.lock().ok())
                    .and_then(|s| s.load_contact_profile(&jid, common_gid.as_deref()).ok())
                    .unwrap_or_else(|| ContactProfileData {
                        jid: jid.clone(),
                        display_name: "Contato".to_string(),
                        phone_number: None,
                        about: None,
                        verified_name: None,
                        avatar_path: None,
                        full_photo_path: None,
                        dm_chat_jid: None,
                        shared_scope_label: "Nesta conversa".to_string(),
                        shared: SharedItemsBundle::default(),
                        common_groups: Vec::new(),
                    });
                let shared_decode_task = self.queue_media_decodes_for_shared(&data.shared);
                self.right_panel = Some(RightPanel::ContactProfile {
                    data,
                    common_gid: common_gid.clone(),
                    tab: InfoTab::Media,
                    loading: true,
                });
                let _ = self.cmd_tx.send(WaCommand::FetchContactProfile { jid, common_gid });
                return shared_decode_task;
            }
            Message::OpenGroupInfo(group_jid) => {
                self.open_message_menu = None;
                self.chat_header_menu_open = false;
                self.sidebar_menu_open = false;
                self.previous_right_panel = None;
                let data = self
                    .storage
                    .as_ref()
                    .and_then(|s| s.lock().ok())
                    .and_then(|s| s.load_group_info(&group_jid).ok())
                    .unwrap_or_else(|| GroupInfoData {
                        jid: group_jid.clone(),
                        name: "Grupo".to_string(),
                        description: None,
                        creation_time: None,
                        avatar_path: None,
                        full_photo_path: None,
                        participants: Vec::new(),
                        participant_count: 0,
                        shared: SharedItemsBundle::default(),
                    });
                let shared_decode_task = self.queue_media_decodes_for_shared(&data.shared);
                self.right_panel = Some(RightPanel::GroupInfo {
                    data,
                    tab: InfoTab::Members,
                    loading: true,
                });
                let _ = self.cmd_tx.send(WaCommand::FetchGroupInfo { group_jid });
                return shared_decode_task;
            }
            Message::SetInfoTab(new_tab) => {
                match &mut self.right_panel {
                    Some(RightPanel::ContactProfile { tab, .. }) => *tab = new_tab,
                    Some(RightPanel::GroupInfo { tab, .. }) => *tab = new_tab,
                    _ => {}
                }
            }
            Message::BackRightPanel => {
                if let Some(prev) = self.previous_right_panel.take() {
                    self.right_panel = Some(prev);
                } else {
                    self.right_panel = None;
                }
            }
            Message::CloseRightPanel => {
                self.right_panel = None;
                self.previous_right_panel = None;
            }
            Message::OpenPhotoLightbox {
                jid,
                title,
                is_group,
                common_gid,
            } => {
                let existing = crate::avatars::find_existing_full_avatar(&jid);
                if let Some(ref p) = existing {
                    let needs = self
                        .full_photo_handles
                        .get(&jid)
                        .map(|(cp, _)| cp != p)
                        .unwrap_or(true);
                    if needs {
                        self.full_photo_handles
                            .insert(jid.clone(), (p.clone(), image::Handle::from_path(p)));
                    }
                }
                self.photo_lightbox = Some(PhotoLightboxState {
                    jid: jid.clone(),
                    title,
                    is_group,
                    full_path: existing,
                    loading: true,
                });
                let _ = self.cmd_tx.send(WaCommand::FetchFullPhoto {
                    jid,
                    is_group,
                    common_gid,
                });
            }
            Message::ClosePhotoLightbox => {
                self.photo_lightbox = None;
            }
            Message::OpenMediaLightbox {
                local_path,
                caption,
                file_name,
            } => {
                self.open_message_menu = None;
                self.attach_menu_open = false;
                let gallery = self.collect_chat_image_gallery(&local_path, &caption, &file_name);
                let gallery_idx = gallery
                    .iter()
                    .position(|(p, _, _)| p == &local_path)
                    .unwrap_or(0);
                let handle = self
                    .media_handles
                    .get(&local_path)
                    .cloned()
                    .unwrap_or_else(|| image::Handle::from_path(&local_path));
                self.media_lightbox = Some(MediaLightboxState {
                    local_path,
                    caption,
                    file_name,
                    handle,
                    gallery,
                    gallery_idx,
                    zoom: 1.0,
                });
            }
            Message::CloseMediaLightbox => {
                self.media_lightbox = None;
            }
            Message::LightboxPrev => {
                if let Some(lb) = &mut self.media_lightbox
                    && lb.gallery.len() > 1
                {
                    let next_idx = if lb.gallery_idx == 0 {
                        lb.gallery.len() - 1
                    } else {
                        lb.gallery_idx - 1
                    };
                    let (lp, cap, fname) = lb.gallery[next_idx].clone();
                    let handle = self
                        .media_handles
                        .get(&lp)
                        .cloned()
                        .unwrap_or_else(|| image::Handle::from_path(&lp));
                    lb.gallery_idx = next_idx;
                    lb.local_path = lp;
                    lb.caption = cap;
                    lb.file_name = fname;
                    lb.handle = handle;
                    lb.zoom = 1.0;
                }
            }
            Message::LightboxNext => {
                if let Some(lb) = &mut self.media_lightbox
                    && lb.gallery.len() > 1
                {
                    let next_idx = (lb.gallery_idx + 1) % lb.gallery.len();
                    let (lp, cap, fname) = lb.gallery[next_idx].clone();
                    let handle = self
                        .media_handles
                        .get(&lp)
                        .cloned()
                        .unwrap_or_else(|| image::Handle::from_path(&lp));
                    lb.gallery_idx = next_idx;
                    lb.local_path = lp;
                    lb.caption = cap;
                    lb.file_name = fname;
                    lb.handle = handle;
                    lb.zoom = 1.0;
                }
            }
            Message::LightboxToggleZoom => {
                if let Some(lb) = &mut self.media_lightbox {
                    lb.zoom = next_lightbox_zoom(lb.zoom);
                }
            }
            Message::LightboxZoomOut => {
                if let Some(lb) = &mut self.media_lightbox {
                    lb.zoom = zoom_out_lightbox(lb.zoom);
                }
            }
            Message::SaveMediaAs {
                source_path,
                file_name,
            } => {
                return Task::perform(
                    async move {
                        let dest_opt = tokio::task::spawn_blocking(move || {
                            rfd::FileDialog::new()
                                .set_file_name(&file_name)
                                .save_file()
                        })
                        .await
                        .ok()
                        .flatten();
                        let dest = dest_opt?;
                        match std::fs::copy(&source_path, &dest) {
                            Ok(_) => Some(Ok(dest.to_string_lossy().to_string())),
                            Err(e) => Some(Err(format!("Falha ao salvar arquivo: {e}"))),
                        }
                    },
                    Message::MediaSaved,
                );
            }
            Message::MediaSaved(result) => match result {
                Some(Ok(dest)) => {
                    let name = file_name_from_path(&dest);
                    self.banner = Some((format!("Arquivo salvo: {name}"), false));
                }
                Some(Err(err)) => {
                    self.banner = Some((err, true));
                }
                None => {}
            },
            Message::DownloadMedia(message_id) => {
                if let Some(chat_jid) = self.selected_chat.clone() {
                    self.mark_message_downloading(&chat_jid, &message_id);
                    let _ = self.cmd_tx.send(WaCommand::DownloadMedia {
                        chat_jid,
                        message_id,
                    });
                }
            }
            Message::DownloadMediaInChat {
                chat_jid,
                message_id,
            } => {
                self.mark_message_downloading(&chat_jid, &message_id);
                let _ = self.cmd_tx.send(WaCommand::DownloadMedia {
                    chat_jid,
                    message_id,
                });
            }
            Message::RequestOldMedia(message_id) => {
                if let Some(chat_jid) = self.selected_chat.clone() {
                    self.mark_message_downloading(&chat_jid, &message_id);
                    let _ = self.cmd_tx.send(WaCommand::RequestOldMediaFromPhone {
                        chat_jid,
                        message_id,
                    });
                }
            }
            Message::FetchOlderHistory => {
                if let Some(chat_jid) = self.selected_chat.clone()
                    && self.loading_older_history.insert(chat_jid.clone())
                {
                    let _ = self.cmd_tx.send(WaCommand::FetchOlderHistory {
                        chat_jid,
                        count: 50,
                    });
                }
            }
            Message::StickerTick => {
                let active_paths = self.active_chat_sticker_paths();
                for (path, st) in &mut self.animated_stickers {
                    if !active_paths.contains(path) || st.frames.len() <= 1 {
                        continue;
                    }
                    st.elapsed_ms = st.elapsed_ms.saturating_add(STICKER_TICK_MS);
                    let delay = st.frames[st.current_frame].1.max(33);
                    if st.elapsed_ms >= delay {
                        st.elapsed_ms %= delay;
                        st.current_frame = (st.current_frame + 1) % st.frames.len();
                    }
                }
            }
            Message::AnimatedStickerLoaded { path, frames } => {
                self.loading_animated_stickers.remove(&path);
                match frames {
                    Ok(decoded) if decoded.len() > 1 => {
                        let handles = decoded
                            .into_iter()
                            .map(|f| {
                                (
                                    image::Handle::from_rgba(f.width, f.height, f.rgba),
                                    f.delay_ms.max(33),
                                )
                            })
                            .collect();
                        self.animated_stickers.insert(
                            path,
                            AnimatedStickerState {
                                frames: handles,
                                current_frame: 0,
                                elapsed_ms: 0,
                            },
                        );
                        if self.animated_stickers.len() > MAX_CACHED_ANIMATED_STICKERS {
                            let active = self.active_chat_sticker_paths();
                            self.animated_stickers.retain(|k, _| active.contains(k));
                        }
                    }
                    Ok(mut decoded) if decoded.len() == 1 => {
                        let frame = decoded.remove(0);
                        self.media_handles
                            .entry(path.clone())
                            .or_insert_with(|| {
                                image::Handle::from_rgba(frame.width, frame.height, frame.rgba)
                            });
                        self.failed_animated_stickers.insert(path);
                    }
                    _ => {
                        self.failed_animated_stickers.insert(path);
                    }
                }
            }
            Message::MediaHandlesDecoded(results) => {
                for (path, decoded) in results {
                    self.loading_media_handles.remove(&path);
                    match decoded {
                        Ok((w, h, rgba)) => {
                            self.media_handles
                                .insert(path, image::Handle::from_rgba(w, h, rgba));
                        }
                        Err(err) => {
                            tracing::warn!("Falha ao decodificar mídia em cache: {err}");
                            self.failed_media_handles.insert(path);
                        }
                    }
                }
            }
            Message::OpenVideoModal {
                local_path,
                caption,
                is_gif,
            } => {
                self.open_message_menu = None;
                self.attach_menu_open = false;
                if let Some(mut audio) = self.audio_player.take() {
                    audio.player.stop();
                }
                if let Some(mut old) = self.video_modal.take() {
                    old.player.stop();
                }
                match VideoPlayer::open(Path::new(&local_path), is_gif) {
                    Ok(mut player) => {
                        let initial_frame = player
                            .poll_frame()
                            .map(|f| image::Handle::from_rgba(f.width, f.height, f.rgba));
                        let file_name = file_name_from_path(&local_path);
                        self.video_modal = Some(VideoModalState {
                            player,
                            current_frame: initial_frame,
                            caption,
                            local_path,
                            file_name,
                            is_gif,
                        });
                    }
                    Err(err) => {
                        self.banner = Some((
                            format!("Não foi possível reproduzir o vídeo: {err}"),
                            true,
                        ));
                    }
                }
            }
            Message::CloseVideoModal => {
                if let Some(mut modal) = self.video_modal.take() {
                    modal.player.stop();
                }
            }
            Message::VideoTick => {
                if let Some(modal) = &mut self.video_modal
                    && let Some(frame) = modal.player.poll_frame()
                {
                    modal.current_frame =
                        Some(image::Handle::from_rgba(frame.width, frame.height, frame.rgba));
                }
            }
            Message::VideoTogglePlay => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.toggle_play();
                }
            }
            Message::VideoSeek(secs) => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.seek(secs);
                    if let Some(frame) = modal.player.poll_frame() {
                        modal.current_frame =
                            Some(image::Handle::from_rgba(frame.width, frame.height, frame.rgba));
                    }
                }
            }
            Message::VideoToggleMute => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.toggle_mute();
                }
            }
            Message::VideoVolumeChanged(vol) => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.set_volume(vol);
                    if vol > 0.01 && modal.player.is_muted() {
                        modal.player.toggle_mute();
                    }
                }
            }
            Message::PickMediaFile { sticker } => {
                self.attach_menu_open = false;
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let dialog = if sticker {
                                rfd::FileDialog::new().add_filter(
                                    "Imagem ou figurinha",
                                    &["webp", "png", "jpg", "jpeg"],
                                )
                            } else {
                                rfd::FileDialog::new().add_filter(
                                    "Foto ou vídeo",
                                    &["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "webm"],
                                )
                            };
                            dialog
                                .pick_file()
                                .map(|p| p.to_string_lossy().to_string())
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    move |path| Message::MediaFilePicked { sticker, path },
                );
            }
            Message::MediaFilePicked { sticker, path } => {
                let Some(file_path) = path else {
                    return Task::none();
                };
                let (kind, default_gif) = classify_picked_media_kind(&file_path, sticker);
                let file_name = file_name_from_path(&file_path);
                let file_size = std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
                let preview_handle = if is_previewable_image_path(&file_path) {
                    Some(image::Handle::from_path(&file_path))
                } else {
                    None
                };
                self.send_preview = Some(SendPreviewState {
                    kind,
                    file_path,
                    file_name,
                    file_size,
                    caption: String::new(),
                    gif_playback: default_gif,
                    preview_handle,
                });
            }
            Message::PickDocumentFile => {
                self.attach_menu_open = false;
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(|| {
                            rfd::FileDialog::new()
                                .pick_file()
                                .map(|p| p.to_string_lossy().to_string())
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    Message::DocumentFilePicked,
                );
            }
            Message::DocumentFilePicked(path) => {
                if let Some(file_path) = path {
                    self.open_send_preview_for_path(file_path, SendPreviewKind::Document, false);
                }
            }
            Message::OpenDocumentFile(path) => {
                if let Err(err) = open_document_with_os(&path) {
                    self.banner = Some((format!("Não foi possível abrir o arquivo: {err}"), true));
                }
            }
            Message::SendPreviewCaptionChanged(value) => {
                if let Some(preview) = &mut self.send_preview {
                    preview.caption = value;
                }
            }
            Message::SendPreviewToggleGif(checked) => {
                if let Some(preview) = &mut self.send_preview {
                    preview.gif_playback = checked;
                }
            }
            Message::ConfirmSendPreview => {
                if let Some(preview) = self.send_preview.take()
                    && let Some(chat_jid) = self.selected_chat.clone()
                {
                    let caption = {
                        let trimmed = preview.caption.trim();
                        (!trimmed.is_empty()).then(|| trimmed.to_string())
                    };
                    let reply_to = self.replying_to.take();
                    match preview.kind {
                        SendPreviewKind::Image => {
                            let _ = self.cmd_tx.send(WaCommand::SendImage {
                                chat_jid,
                                file_path: preview.file_path,
                                caption,
                                reply_to,
                            });
                        }
                        SendPreviewKind::Video => {
                            let _ = self.cmd_tx.send(WaCommand::SendVideo {
                                chat_jid,
                                file_path: preview.file_path,
                                caption,
                                gif_playback: preview.gif_playback,
                                reply_to,
                            });
                        }
                        SendPreviewKind::Sticker => {
                            let _ = self.cmd_tx.send(WaCommand::SendSticker {
                                chat_jid,
                                file_path: preview.file_path,
                                reply_to,
                            });
                        }
                        SendPreviewKind::Document => {
                            let _ = self.cmd_tx.send(WaCommand::SendDocument {
                                chat_jid,
                                file_path: preview.file_path,
                                caption,
                                reply_to,
                            });
                        }
                    }
                }
            }
            Message::CancelSendPreview => {
                self.send_preview = None;
            }
            Message::AudioTogglePlay {
                message_id,
                local_path,
                duration_secs,
                from_me,
                sender_jid,
            } => {
                let Some(chat_jid) = self.selected_chat.clone() else {
                    return Task::none();
                };
                let is_same = self
                    .audio_player
                    .as_ref()
                    .is_some_and(|a| a.chat_jid == chat_jid && a.message_id == message_id);
                if is_same {
                    if let Some(ref mut modal) = self.audio_player {
                        let will_play = !modal.player.is_playing();
                        if will_play {
                            if modal.player.is_finished() {
                                modal.player.seek(0.0);
                            }
                            if let Some(mut v) = self.video_modal.take() {
                                v.player.stop();
                            }
                        }
                        modal.player.toggle_play();
                    }
                } else {
                    if let Some(mut old_audio) = self.audio_player.take() {
                        old_audio.player.stop();
                    }
                    if let Some(mut old_video) = self.video_modal.take() {
                        old_video.player.stop();
                    }
                    match AudioPlayer::open(Path::new(&local_path), duration_secs) {
                        Ok(mut player) => {
                            player.toggle_play();
                            self.audio_player = Some(AudioModalState {
                                chat_jid: chat_jid.clone(),
                                message_id: message_id.clone(),
                                player,
                                speed: 1.0,
                            });
                            if !from_me && self.played_audio_ids.insert(message_id.clone()) {
                                let _ = self.cmd_tx.send(WaCommand::MarkAudioPlayed {
                                    chat_jid,
                                    message_id,
                                    sender_jid,
                                });
                            }
                        }
                        Err(err) => {
                            self.banner = Some((
                                format!("Não foi possível reproduzir o áudio: {err}"),
                                true,
                            ));
                        }
                    }
                }
            }
            Message::AudioSeek {
                message_id,
                local_path,
                duration_secs,
                fraction,
            } => {
                let frac = fraction.clamp(0.0, 1.0);
                let Some(chat_jid) = self.selected_chat.clone() else {
                    return Task::none();
                };
                let is_same = self
                    .audio_player
                    .as_ref()
                    .is_some_and(|a| a.chat_jid == chat_jid && a.message_id == message_id);
                if is_same {
                    if let Some(ref mut modal) = self.audio_player {
                        let dur = modal.player.duration_secs();
                        let target = if dur > 0.0 {
                            dur * frac
                        } else {
                            duration_secs.unwrap_or(0) as f64 * frac
                        };
                        modal.player.seek(target);
                    }
                } else {
                    if let Some(mut old_audio) = self.audio_player.take() {
                        old_audio.player.stop();
                    }
                    if let Some(mut old_video) = self.video_modal.take() {
                        old_video.player.stop();
                    }
                    match AudioPlayer::open(Path::new(&local_path), duration_secs) {
                        Ok(mut player) => {
                            let dur = player.duration_secs().max(duration_secs.unwrap_or(0) as f64);
                            player.seek(dur * frac);
                            player.toggle_play();
                            self.audio_player = Some(AudioModalState {
                                chat_jid,
                                message_id,
                                player,
                                speed: 1.0,
                            });
                        }
                        Err(err) => {
                            self.banner = Some((
                                format!("Não foi possível reproduzir o áudio: {err}"),
                                true,
                            ));
                        }
                    }
                }
            }
            Message::AudioCycleSpeed { message_id } => {
                if let Some(ref mut modal) = self.audio_player
                    && modal.message_id == message_id
                {
                    let next = next_audio_speed(modal.speed);
                    modal.speed = next;
                    modal.player.set_speed(next);
                }
            }
            Message::AudioTick => {
                if let Some(ref mut modal) = self.audio_player
                    && modal.player.is_finished()
                {
                    modal.player.stop();
                }
            }
            Message::StartVoiceRecording => {
                let Some(chat_jid) = self.selected_chat.clone() else {
                    return Task::none();
                };
                if self.voice_recorder.is_some() {
                    return Task::none();
                }
                if let Some(mut audio) = self.audio_player.take() {
                    audio.player.stop();
                }
                if let Some(mut video) = self.video_modal.take() {
                    video.player.stop();
                }
                self.editing_target = None;
                self.attach_menu_open = false;
                match VoiceRecorder::start() {
                    Ok(rec) => {
                        self.voice_recorder = Some(rec);
                        let _ = self.cmd_tx.send(WaCommand::SendChatState {
                            chat_jid,
                            state: ChatActivityKind::Recording,
                        });
                    }
                    Err(err) => {
                        self.banner = Some((
                            format!("Não foi possível iniciar gravação de áudio: {err}"),
                            true,
                        ));
                    }
                }
            }
            Message::CancelVoiceRecording => {
                if let Some(rec) = self.voice_recorder.take() {
                    rec.cancel();
                }
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid,
                        state: ChatActivityKind::Paused,
                    });
                }
            }
            Message::FinishVoiceRecording => {
                let Some(rec) = self.voice_recorder.take() else {
                    return Task::none();
                };
                let Some(chat_jid) = self.selected_chat.clone() else {
                    rec.cancel();
                    return Task::none();
                };
                let _ = self.cmd_tx.send(WaCommand::SendChatState {
                    chat_jid: chat_jid.clone(),
                    state: ChatActivityKind::Paused,
                });
                match rec.finish() {
                    Ok(recorded) => {
                        let reply_to = self.replying_to.take();
                        let _ = self.cmd_tx.send(WaCommand::SendAudio {
                            chat_jid,
                            file_path: recorded.file_path,
                            duration_secs: recorded.duration_secs,
                            waveform: recorded.waveform,
                            ptt: true,
                            reply_to,
                        });
                    }
                    Err(err) => {
                        self.banner = Some((
                            format!("Falha ao finalizar gravação: {err}"),
                            true,
                        ));
                    }
                }
            }
            Message::ToggleReaction { message_id, emoji } => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(msg) = self.find_message_in_selected(&message_id)
                {
                    let already_reacted = msg
                        .reactions
                        .iter()
                        .any(|r| r.reacted_by_me && r.emoji == emoji);
                    let send_emoji = if already_reacted {
                        String::new()
                    } else {
                        emoji
                    };
                    let _ = self.cmd_tx.send(WaCommand::SendReaction {
                        chat_jid,
                        message_id: msg.id.clone(),
                        sender_jid: msg.sender.clone(),
                        from_me: msg.from_me,
                        emoji: send_emoji,
                    });
                }
            }
            Message::StartEdit(msg_id) => {
                self.open_message_menu = None;
                let editable = self
                    .find_message_in_selected(&msg_id)
                    .filter(|msg| can_edit_message(msg, Utc::now().timestamp()))
                    .map(|msg| (msg.id.clone(), msg.body.clone()));
                if let Some((id, body)) = editable {
                    if let Some(rec) = self.voice_recorder.take() {
                        rec.cancel();
                    }
                    self.replying_to = None;
                    self.editing_target = Some((id, body.clone()));
                    self.set_draft_text(&body);
                }
            }
            Message::CancelEdit => {
                self.editing_target = None;
                self.set_draft_text("");
                if let Some(chat_jid) = self.selected_chat.clone()
                    && self.last_composing_sent.remove(&chat_jid).is_some()
                {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid,
                        state: ChatActivityKind::Paused,
                    });
                }
            }
            Message::CheckClipboardImagePaste => {
                if self.selected_chat.is_none()
                    || self.video_modal.is_some()
                    || self.media_lightbox.is_some()
                    || self.photo_lightbox.is_some()
                {
                    return Task::none();
                }
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(read_clipboard_image_to_temp_png)
                            .await
                            .ok()
                            .flatten()
                    },
                    Message::ClipboardImageReady,
                );
            }
            Message::ClipboardImageReady(path_opt) => {
                if let Some(file_path) = path_opt
                    && self.selected_chat.is_some()
                {
                    self.open_send_preview_for_path(file_path, SendPreviewKind::Image, false);
                }
            }
            Message::FileDragHovered => {
                if self.selected_chat.is_some() {
                    self.is_dragging_file = true;
                }
            }
            Message::FileDragLeft => {
                self.is_dragging_file = false;
            }
            Message::FileDropped(file_path) => {
                self.is_dragging_file = false;
                if self.selected_chat.is_none() {
                    return Task::none();
                }
                let (kind, default_gif) = classify_dropped_file_kind(&file_path);
                self.open_send_preview_for_path(file_path, kind, default_gif);
            }
            Message::WindowFocused(focused) => {
                self.window_focused = focused;
            }
            Message::ToggleNotificationSound => {
                self.settings.sound_enabled = !self.settings.sound_enabled;
                self.notifications_sound_enabled = self.settings.sound_enabled;
                self.persist_settings();
                self.sidebar_menu_open = false;
            }
            Message::PresenceTick => {
                let now = Instant::now();
                let expired: Vec<String> = self
                    .typing_expiry
                    .iter()
                    .filter(|(_, exp)| **exp <= now)
                    .map(|(k, _)| k.clone())
                    .collect();
                for jid in expired {
                    self.typing_expiry.remove(&jid);
                    if matches!(
                        self.presences.get(&jid),
                        Some(ChatPresenceStatus::Typing(_) | ChatPresenceStatus::Recording(_))
                    ) {
                        self.presences.remove(&jid);
                    }
                }
            }
            Message::OpenDmFromProfile(target) => {
                self.right_panel = None;
                self.previous_right_panel = None;
                if self.chats.iter().any(|c| c.jid == target) {
                    return self.update(Message::SelectChat(target));
                }
                let _ = self.cmd_tx.send(WaCommand::StartNewChat { phone: target });
            }
            Message::StartReply(msg_id) => {
                self.open_message_menu = None;
                if let Some(msg) = self.find_message_in_selected(&msg_id)
                    && !msg.is_deleted
                {
                    self.replying_to = Some(ReplyTarget {
                        message_id: msg.id.clone(),
                        sender_jid: msg.sender.clone(),
                        sender_name: if msg.from_me {
                            "Você".to_string()
                        } else {
                            msg.sender_name.clone()
                        },
                        body: msg.body.clone(),
                        from_me: msg.from_me,
                    });
                }
            }
            Message::CancelReply => {
                self.replying_to = None;
            }
            Message::EnterSelectionMode(initial_id) => {
                self.open_message_menu = None;
                self.chat_header_menu_open = false;
                self.selection_mode = true;
                self.selected_messages.clear();
                if let Some(id) = initial_id {
                    self.selected_messages.insert(id);
                }
            }
            Message::ExitSelectionMode => {
                self.selection_mode = false;
                self.selected_messages.clear();
            }
            Message::ToggleMessageSelected(msg_id) => {
                if !self.selected_messages.remove(&msg_id) {
                    self.selected_messages.insert(msg_id);
                }
            }
            Message::OpenForwardForMessage(msg_id) => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    self.forward_modal = Some(ForwardModalState {
                        source: ForwardSource::ChatMessages {
                            source_chat_jid: chat_jid,
                            message_ids: vec![msg_id],
                        },
                        item_count: 1,
                        search: String::new(),
                        selected_targets: HashSet::new(),
                    });
                }
            }
            Message::OpenForwardChannelPost {
                channel_jid,
                post_id,
            } => {
                self.forward_modal = Some(ForwardModalState {
                    source: ForwardSource::ChannelPost {
                        channel_jid,
                        post_id,
                    },
                    item_count: 1,
                    search: String::new(),
                    selected_targets: HashSet::new(),
                });
            }
            Message::OpenForwardForSelected => {
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let ids: Vec<String> = self
                        .selected_messages_ordered()
                        .into_iter()
                        .filter(|m| !m.is_deleted)
                        .map(|m| m.id.clone())
                        .collect();
                    if !ids.is_empty() {
                        let item_count = ids.len();
                        self.forward_modal = Some(ForwardModalState {
                            source: ForwardSource::ChatMessages {
                                source_chat_jid: chat_jid,
                                message_ids: ids,
                            },
                            item_count,
                            search: String::new(),
                            selected_targets: HashSet::new(),
                        });
                    }
                }
            }
            Message::ForwardSearchChanged(value) => {
                if let Some(modal) = &mut self.forward_modal {
                    modal.search = value;
                }
            }
            Message::ToggleForwardTarget(jid) => {
                if let Some(modal) = &mut self.forward_modal
                    && !modal.selected_targets.remove(&jid)
                {
                    modal.selected_targets.insert(jid);
                }
            }
            Message::ConfirmForward => {
                if let Some(modal) = self.forward_modal.take() {
                    let targets: Vec<String> = modal.selected_targets.into_iter().collect();
                    if !targets.is_empty() {
                        match modal.source {
                            ForwardSource::ChatMessages {
                                source_chat_jid,
                                message_ids,
                            } if !message_ids.is_empty() => {
                                let _ = self.cmd_tx.send(WaCommand::ForwardMessages {
                                    source_chat_jid,
                                    message_ids,
                                    target_chat_jids: targets,
                                });
                                self.selection_mode = false;
                                self.selected_messages.clear();
                            }
                            ForwardSource::ChannelPost {
                                channel_jid,
                                post_id,
                            } => {
                                let target_count = targets.len();
                                let _ = self.cmd_tx.send(WaCommand::ForwardChannelPost {
                                    channel_jid,
                                    post_id,
                                    target_chat_jids: targets,
                                });
                                return self.show_toast(format!(
                                    "Encaminhando publicação para {target_count} conversa(s)..."
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
            Message::CancelForward => {
                self.forward_modal = None;
            }
            Message::OpenDeleteForMessage(msg_id) => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let can_revoke = self
                        .find_message_in_selected(&msg_id)
                        .map(|m| m.from_me && !m.is_deleted)
                        .unwrap_or(false);
                    self.delete_modal = Some(DeleteModalState {
                        chat_jid,
                        message_ids: vec![msg_id],
                        can_delete_for_everyone: can_revoke,
                    });
                }
            }
            Message::OpenDeleteForSelected => {
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let selected = self.selected_messages_ordered();
                    if !selected.is_empty() {
                        let can_revoke = selected.iter().all(|m| m.from_me && !m.is_deleted);
                        let ids = selected.into_iter().map(|m| m.id.clone()).collect();
                        self.delete_modal = Some(DeleteModalState {
                            chat_jid,
                            message_ids: ids,
                            can_delete_for_everyone: can_revoke,
                        });
                    }
                }
            }
            Message::ConfirmDeleteForMe => {
                if let Some(modal) = self.delete_modal.take() {
                    let _ = self.cmd_tx.send(WaCommand::DeleteMessagesForMe {
                        chat_jid: modal.chat_jid,
                        message_ids: modal.message_ids,
                    });
                    self.selection_mode = false;
                    self.selected_messages.clear();
                }
            }
            Message::ConfirmDeleteForEveryone => {
                if let Some(modal) = self.delete_modal.take() {
                    let _ = self.cmd_tx.send(WaCommand::RevokeMessagesForEveryone {
                        chat_jid: modal.chat_jid,
                        message_ids: modal.message_ids,
                    });
                    self.selection_mode = false;
                    self.selected_messages.clear();
                }
            }
            Message::CancelDelete => {
                self.delete_modal = None;
            }
            Message::Reconnect => {
                self.banner = None;
                self.qr_data = None;
                self.sidebar_menu_open = false;
                let _ = self.cmd_tx.send(WaCommand::Reconnect);
            }
            Message::Logout => {
                self.banner = None;
                self.qr_data = None;
                self.chats.clear();
                self.avatar_handles.clear();
                self.sender_avatars.clear();
                self.full_photo_handles.clear();
                self.media_handles.clear();
                self.loading_media_handles.clear();
                self.failed_media_handles.clear();
                self.animated_stickers.clear();
                self.loading_animated_stickers.clear();
                self.failed_animated_stickers.clear();
                self.auto_requested_media.clear();
                self.auto_requested_status_media.clear();
                self.loading_channel_posts.clear();
                self.extra_avatar_handles.clear();
                self.loading_older_history.clear();
                self.played_audio_ids.clear();
                self.presences.clear();
                self.typing_expiry.clear();
                self.last_composing_sent.clear();
                self.is_dragging_file = false;
                self.messages_by_chat.clear();
                self.selected_chat = None;
                self.clear_chat_transient_ui();
                self.sidebar_menu_open = false;
                let _ = self.cmd_tx.send(WaCommand::Logout);
            }
            Message::DismissBanner => {
                self.banner = None;
            }
            // ---- Bloco 1 ----
            Message::TogglePickerTray => {
                self.picker_open = !self.picker_open;
                self.attach_menu_open = false;
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.chat_context_menu = None;
                self.open_message_menu = None;
                if self.picker_open {
                    return self.load_recent_stickers_and_decode();
                }
            }
            Message::SetPickerTab(tab) => {
                self.picker_tab = tab;
                if tab == PickerTab::Stickers {
                    return self.load_recent_stickers_and_decode();
                }
            }
            Message::SetEmojiCategory(idx) => {
                self.emoji_category_idx = idx;
            }
            Message::EmojiSearchChanged(val) => {
                self.emoji_search_query = val;
            }
            Message::ToggleGroupMemberMenu(jid) => {
                if self.open_group_member_menu.as_deref() == Some(jid.as_str()) {
                    self.open_group_member_menu = None;
                } else {
                    self.open_group_member_menu = Some(jid);
                }
            }
            Message::OpenMyProfile => {
                self.previous_right_panel = None;
                self.right_panel = Some(RightPanel::MyProfile);
                if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                    self.rail_section = RailSection::Chats;
                }
            }
            Message::OpenStatusFromProfile => {
                self.right_panel = None;
                self.rail_section = RailSection::Status;
                self.reload_statuses();
                return self.prefetch_unviewed_status_media();
            }
            Message::InsertEmoji(emoji) => {
                self.draft_editor.perform(text_editor::Action::Edit(
                    text_editor::Edit::Paste(Arc::new(emoji.to_string())),
                ));
                let new_text = self.draft_editor.text();
                self.draft = new_text
                    .strip_suffix("\r\n")
                    .or_else(|| new_text.strip_suffix('\n'))
                    .unwrap_or(&new_text)
                    .to_string();
                self.send_composing_if_needed();
            }
            Message::SendRecentSticker(file_path) => {
                self.picker_open = false;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let reply_to = self.replying_to.take();
                    let _ = self.cmd_tx.send(WaCommand::SendSticker {
                        chat_jid,
                        file_path,
                        reply_to,
                    });
                }
            }
            Message::OpenUrl(url) => {
                if let Err(err) = open_url_in_browser(&url) {
                    return self.show_toast(format!("Não foi possível abrir o link: {err}"));
                }
            }
            Message::LinkPreviewLoaded { url, data } => {
                self.fetching_link_previews.remove(&url);
                if let Some(preview) = data {
                    let mut targets = Vec::new();
                    if let Some(ref img_path) = preview.image_path
                        && !img_path.is_empty()
                    {
                        targets.push((img_path.clone(), MAX_THUMB_DECODE_SIDE));
                    }
                    self.link_previews.insert(url, preview);
                    if !targets.is_empty() {
                        return self.queue_media_decodes(targets);
                    }
                }
            }
            Message::InsertMention { display_name } => {
                let before = extract_text_before_cursor(&self.draft_editor);
                if let Some((at_pos, _)) = extract_mention_query(&before) {
                    let full = self.draft_editor.text();
                    let full = full
                        .strip_suffix("\r\n")
                        .or_else(|| full.strip_suffix('\n'))
                        .unwrap_or(&full);
                    let before_len = before.len().min(full.len());
                    let after = &full[before_len..];
                    let safe_name = display_name.replace("@lid", "").trim().to_string();
                    let inserted = format!("@{} ", safe_name);
                    let next = format!("{}{}{}", &full[..at_pos], inserted, after);
                    self.set_draft_text(&next);
                }
                self.mention_query = None;
                self.mention_dismissed_for = None;
            }
            Message::DismissMentionPopup => {
                if let Some((_, q)) = self.mention_query.take() {
                    self.mention_dismissed_for = Some(q);
                }
            }
            Message::JumpToMessage(msg_id) => {
                return self.jump_to_message_in_active_chat(&msg_id);
            }
            Message::ClearMessageHighlight(seq) => {
                if self.highlight_seq == seq {
                    self.highlighted_message_id = None;
                }
            }
            Message::ChatScrolled(viewport) => {
                let scrolled_up = viewport.relative_offset().y > 0.015;
                self.chat_scrolled_up = scrolled_up;
                if !scrolled_up {
                    self.unread_below_count = 0;
                }
            }
            Message::ScrollChatToBottom => {
                self.chat_scrolled_up = false;
                self.unread_below_count = 0;
                return snap_chat_to_bottom();
            }
            // ---- Bloco 2 ----
            Message::OpenChatContextMenu(chat_jid) => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.picker_open = false;
                self.open_message_menu = None;
                self.chat_context_menu = Some(ChatContextMenuState { chat_jid });
            }
            Message::TogglePinChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let next = !chat.is_pinned;
                    chat.is_pinned = next;
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_pinned(&chat_jid, next);
                    }
                    let _ = self.cmd_tx.send(WaCommand::PinChat {
                        chat_jid,
                        pinned: next,
                    });
                    self.sort_chats();
                    return self.show_toast(
                        if next {
                            "Conversa fixada."
                        } else {
                            "Conversa desafixada."
                        }
                        .to_string(),
                    );
                }
            }
            Message::ToggleMuteChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let next = !chat.is_muted;
                    chat.is_muted = next;
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_muted(&chat_jid, next);
                    }
                    let _ = self.cmd_tx.send(WaCommand::MuteChat {
                        chat_jid,
                        muted: next,
                    });
                    return self.show_toast(
                        if next {
                            "Conversa silenciada."
                        } else {
                            "Som da conversa reativado."
                        }
                        .to_string(),
                    );
                }
            }
            Message::ToggleArchiveChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let next = !chat.is_archived;
                    chat.is_archived = next;
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_archived(&chat_jid, next);
                    }
                    let _ = self.cmd_tx.send(WaCommand::ArchiveChat {
                        chat_jid,
                        archived: next,
                    });
                    return self.show_toast(
                        if next {
                            "Conversa arquivada."
                        } else {
                            "Conversa desarquivada."
                        }
                        .to_string(),
                    );
                }
            }
            Message::ToggleFavoriteChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let next = !chat.is_favorite;
                    chat.is_favorite = next;
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_favorite(&chat_jid, next);
                    }
                    let _ = self.cmd_tx.send(WaCommand::FavoriteChat {
                        chat_jid,
                        favorite: next,
                    });
                    return self.show_toast(
                        if next {
                            "Adicionada aos favoritos."
                        } else {
                            "Removida dos favoritos."
                        }
                        .to_string(),
                    );
                }
            }
            Message::ToggleUnreadChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let mark_unread = chat.unread_count == 0;
                    chat.unread_count = if mark_unread { 1 } else { 0 };
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_unread(&chat_jid, chat.unread_count);
                    }
                    let _ = self.cmd_tx.send(WaCommand::MarkChatUnread {
                        chat_jid,
                        unread: mark_unread,
                    });
                    return self.show_toast(
                        if mark_unread {
                            "Marcada como não lida."
                        } else {
                            "Marcada como lida."
                        }
                        .to_string(),
                    );
                }
            }
            Message::RequestBlockChat(chat_jid) => {
                self.chat_context_menu = None;
                let name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == chat_jid)
                    .map(|c| safe_display_name(&c.name, &c.jid))
                    .unwrap_or_else(|| "este contato".to_string());
                self.chat_confirm_modal = Some(ChatConfirmAction::Block { jid: chat_jid, name });
            }
            Message::UnblockChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.is_blocked = false;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                    let _ = store.set_chat_blocked(&chat_jid, false);
                }
                let _ = self.cmd_tx.send(WaCommand::BlockContact {
                    jid: chat_jid,
                    blocked: false,
                });
                return self.show_toast("Contato desbloqueado.".to_string());
            }
            Message::RequestClearChat(chat_jid) => {
                self.chat_context_menu = None;
                let name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == chat_jid)
                    .map(|c| safe_display_name(&c.name, &c.jid))
                    .unwrap_or_else(|| "esta conversa".to_string());
                self.chat_confirm_modal = Some(ChatConfirmAction::Clear { jid: chat_jid, name });
            }
            Message::RequestDeleteChat(chat_jid) => {
                self.chat_context_menu = None;
                let name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == chat_jid)
                    .map(|c| safe_display_name(&c.name, &c.jid))
                    .unwrap_or_else(|| "esta conversa".to_string());
                self.chat_confirm_modal = Some(ChatConfirmAction::Delete { jid: chat_jid, name });
            }
            Message::CancelChatAction => {
                self.chat_confirm_modal = None;
            }
            Message::ConfirmChatAction => {
                if let Some(action) = self.chat_confirm_modal.take() {
                    match action {
                        ChatConfirmAction::Block { jid, .. } => {
                            if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                                chat.is_blocked = true;
                            }
                            if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                                let _ = store.set_chat_blocked(&jid, true);
                            }
                            let _ = self.cmd_tx.send(WaCommand::BlockContact {
                                jid,
                                blocked: true,
                            });
                            return self.show_toast("Contato bloqueado.".to_string());
                        }
                        ChatConfirmAction::Clear { jid, .. } => {
                            if let Some(list) = self.messages_by_chat.get_mut(&jid) {
                                list.clear();
                            }
                            if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                                chat.last_message.clear();
                                chat.last_sender_name = None;
                                chat.last_from_me = false;
                                chat.unread_count = 0;
                                chat.pinned_message_id = None;
                            }
                            if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                                let _ = store.clear_chat_messages(&jid);
                            }
                            let _ = self.cmd_tx.send(WaCommand::ClearChat { chat_jid: jid });
                            return self.show_toast("Conversa limpa.".to_string());
                        }
                        ChatConfirmAction::Delete { jid, .. } => {
                            self.messages_by_chat.remove(&jid);
                            self.chats.retain(|c| c.jid != jid);
                            if self.selected_chat.as_deref() == Some(jid.as_str()) {
                                self.selected_chat = None;
                                self.clear_chat_transient_ui();
                            }
                            if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                                let _ = store.delete_chat_local(&jid);
                            }
                            let _ = self.cmd_tx.send(WaCommand::DeleteChat { chat_jid: jid });
                            return self.show_toast("Conversa apagada.".to_string());
                        }
                    }
                }
            }
            Message::ToggleStarMessage(msg_id) => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(info) = self
                        .find_message_in_selected(&msg_id)
                        .map(|m| (m.sender.clone(), m.from_me, !m.is_starred))
                {
                    let (sender_jid, from_me, next_starred) = info;
                    if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                        && let Some(m) = list.iter_mut().find(|m| m.id == msg_id)
                    {
                        m.is_starred = next_starred;
                    }
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_message_starred(&chat_jid, &msg_id, next_starred);
                    }
                    let _ = self.cmd_tx.send(WaCommand::StarMessage {
                        chat_jid,
                        message_id: msg_id,
                        sender_jid,
                        from_me,
                        starred: next_starred,
                    });
                    return self.show_toast(
                        if next_starred {
                            "Mensagem favoritada."
                        } else {
                            "Removida das favoritas."
                        }
                        .to_string(),
                    );
                }
            }
            Message::TogglePinMessage(msg_id) => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(info) = self
                        .find_message_in_selected(&msg_id)
                        .map(|m| (m.sender.clone(), m.from_me, !m.is_pinned))
                {
                    let (sender_jid, from_me, next_pinned) = info;
                    if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                        for m in list.iter_mut() {
                            m.is_pinned = next_pinned && m.id == msg_id;
                        }
                    }
                    if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                        chat.pinned_message_id = if next_pinned {
                            Some(msg_id.clone())
                        } else {
                            None
                        };
                    }
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_pinned_message(
                            &chat_jid,
                            if next_pinned { Some(&msg_id) } else { None },
                        );
                    }
                    let _ = self.cmd_tx.send(WaCommand::PinMessage {
                        chat_jid,
                        message_id: msg_id,
                        sender_jid,
                        from_me,
                        pinned: next_pinned,
                    });
                    return self.show_toast(
                        if next_pinned {
                            "Mensagem fixada no topo."
                        } else {
                            "Mensagem desafixada."
                        }
                        .to_string(),
                    );
                }
            }
            Message::UnpinCurrentMessage => {
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(pinned_id) = self
                        .chats
                        .iter()
                        .find(|c| c.jid == chat_jid)
                        .and_then(|c| c.pinned_message_id.clone())
                {
                    return self.update(Message::TogglePinMessage(pinned_id));
                }
            }
            Message::OpenStarredMessagesDrawer => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.previous_right_panel = None;
                let items = self
                    .storage
                    .as_ref()
                    .and_then(|s| s.lock().ok())
                    .and_then(|s| s.load_starred_messages(100).ok())
                    .unwrap_or_default();
                self.right_panel = Some(RightPanel::StarredMessages { items });
            }
            Message::OpenMessageFromStarred {
                chat_jid,
                message_id,
            } => {
                self.right_panel = None;
                let select_task = self.update(Message::SelectChat(chat_jid));
                let jump_task = self.jump_to_message_in_active_chat(&message_id);
                return Task::batch([select_task, jump_task]);
            }
            Message::OpenCreatePollModal => {
                self.attach_menu_open = false;
                self.picker_open = false;
                self.create_poll_modal = Some(CreatePollModalState {
                    question: String::new(),
                    options: vec![String::new(), String::new()],
                    allow_multiple: false,
                });
            }
            Message::CloseCreatePollModal => {
                self.create_poll_modal = None;
            }
            Message::PollQuestionChanged(q) => {
                if let Some(ref mut modal) = self.create_poll_modal {
                    modal.question = q;
                }
            }
            Message::PollOptionChanged(idx, val) => {
                if let Some(ref mut modal) = self.create_poll_modal
                    && let Some(opt) = modal.options.get_mut(idx)
                {
                    *opt = val;
                }
            }
            Message::AddPollOption => {
                if let Some(ref mut modal) = self.create_poll_modal
                    && modal.options.len() < 6
                {
                    modal.options.push(String::new());
                }
            }
            Message::RemovePollOption(idx) => {
                if let Some(ref mut modal) = self.create_poll_modal
                    && modal.options.len() > 2
                    && idx < modal.options.len()
                {
                    modal.options.remove(idx);
                }
            }
            Message::TogglePollAllowMultiple(allow) => {
                if let Some(ref mut modal) = self.create_poll_modal {
                    modal.allow_multiple = allow;
                }
            }
            Message::SubmitCreatePoll => {
                if let Some(modal) = self.create_poll_modal.take()
                    && let Some(chat_jid) = self.selected_chat.clone()
                {
                    let question = modal.question.trim().to_string();
                    let options: Vec<String> = modal
                        .options
                        .into_iter()
                        .map(|o| o.trim().to_string())
                        .filter(|o| !o.is_empty())
                        .collect();
                    if !question.is_empty() && options.len() >= 2 {
                        let _ = self.cmd_tx.send(WaCommand::CreatePoll {
                            chat_jid,
                            question,
                            options,
                            allow_multiple: modal.allow_multiple,
                        });
                    } else {
                        self.create_poll_modal = Some(CreatePollModalState {
                            question,
                            options: if options.len() >= 2 {
                                options
                            } else {
                                vec![String::new(), String::new()]
                            },
                            allow_multiple: modal.allow_multiple,
                        });
                        return self.show_toast("Informe a pergunta e ao menos 2 opções.".to_string());
                    }
                }
            }
            Message::VotePollOption {
                message_id,
                option_name,
            } => {
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                    && let Some(ref mut poll) = msg.poll
                {
                    let allow_multi = poll.selectable_count != 1;
                    let mut selected: Vec<String> = Vec::new();
                    for opt in &mut poll.options {
                        if opt.name == option_name {
                            opt.voted_by_me = !opt.voted_by_me;
                        } else if !allow_multi {
                            opt.voted_by_me = false;
                        }
                        if opt.voted_by_me {
                            selected.push(opt.name.clone());
                        }
                    }
                    let _ = self.cmd_tx.send(WaCommand::VotePoll {
                        chat_jid,
                        poll_message_id: message_id,
                        poll_sender_jid: msg.sender.clone(),
                        poll_from_me: msg.from_me,
                        selected_options: selected,
                    });
                }
            }
            Message::StartChatFromContactCard(phone) => {
                let cleaned = phone.trim().to_string();
                if !cleaned.is_empty() {
                    let _ = self.cmd_tx.send(WaCommand::StartNewChat { phone: cleaned });
                }
            }
            // ---- Bloco 3 ----
            Message::OpenSettingsPanel => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.previous_right_panel = None;
                self.media_cache_bytes =
                    link_preview::cache_dir_size_bytes(Path::new("media_cache"))
                        + link_preview::cache_dir_size_bytes(Path::new("avatars_cache"));
                self.rail_section = RailSection::Settings;
                self.right_panel = None;
            }
            Message::SetThemeLight(light) => {
                self.settings.theme_light = light;
                self.persist_settings();
            }
            Message::ToggleWallpaper(enabled) => {
                self.settings.wallpaper_enabled = enabled;
                self.persist_settings();
            }
            Message::SetFontScale(scale) => {
                self.settings.font_scale = scale;
                self.persist_settings();
            }
            Message::ToggleNotificationsEnabled(enabled) => {
                self.settings.notifications_enabled = enabled;
                self.persist_settings();
            }
            Message::ToggleSoundEnabled(enabled) => {
                self.settings.sound_enabled = enabled;
                self.notifications_sound_enabled = enabled;
                self.persist_settings();
            }
            Message::ClearMediaCache => {
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(|| {
                            link_preview::clear_media_cache_keep_active()
                                .map_err(|e| e.to_string())
                        })
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                    },
                    Message::MediaCacheCleared,
                );
            }
            Message::MediaCacheCleared(res) => {
                self.media_cache_bytes =
                    link_preview::cache_dir_size_bytes(Path::new("media_cache"))
                        + link_preview::cache_dir_size_bytes(Path::new("avatars_cache"));
                match res {
                    Ok(freed) => {
                        return self.show_toast(format!(
                            "Cache limpo ({} liberados).",
                            format_bytes_human(freed)
                        ));
                    }
                    Err(e) => {
                        return self.show_toast(format!("Erro ao limpar cache: {e}"));
                    }
                }
            }
            Message::StartEditGroupSubject(current) => {
                self.editing_group_subject = Some(current);
            }
            Message::GroupSubjectInputChanged(val) => {
                self.editing_group_subject = Some(val);
            }
            Message::SaveGroupSubject => {
                if let Some(subject) = self.editing_group_subject.take()
                    && let Some(RightPanel::GroupInfo { data, .. }) = self.right_panel.as_mut()
                {
                    let trimmed = subject.trim().to_string();
                    if !trimmed.is_empty() {
                        data.name = trimmed.clone();
                        let _ = self.cmd_tx.send(WaCommand::UpdateGroupSubject {
                            group_jid: data.jid.clone(),
                            subject: trimmed,
                        });
                    }
                }
            }
            Message::CancelEditGroupSubject => {
                self.editing_group_subject = None;
            }
            Message::StartEditGroupDescription(current) => {
                self.editing_group_description = Some(current);
            }
            Message::GroupDescriptionInputChanged(val) => {
                self.editing_group_description = Some(val);
            }
            Message::SaveGroupDescription => {
                if let Some(desc) = self.editing_group_description.take()
                    && let Some(RightPanel::GroupInfo { data, .. }) = self.right_panel.as_mut()
                {
                    let trimmed = desc.trim().to_string();
                    data.description = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.clone())
                    };
                    let _ = self.cmd_tx.send(WaCommand::UpdateGroupDescription {
                        group_jid: data.jid.clone(),
                        description: trimmed,
                    });
                }
            }
            Message::CancelEditGroupDescription => {
                self.editing_group_description = None;
            }
            Message::RequestGroupInviteLink(group_jid) => {
                let _ = self.cmd_tx.send(WaCommand::GetGroupInviteLink { group_jid });
            }
            Message::GroupMemberQuickAction {
                group_jid,
                participant_jid,
                action,
            } => {
                let _ = self.cmd_tx.send(WaCommand::UpdateGroupParticipant {
                    group_jid,
                    participant_jid,
                    action,
                });
            }
            Message::RequestLeaveGroup(group_jid) => {
                self.confirm_leave_group_jid = Some(group_jid);
            }
            Message::CancelLeaveGroup => {
                self.confirm_leave_group_jid = None;
            }
            Message::ConfirmLeaveGroup(group_jid) => {
                self.confirm_leave_group_jid = None;
                self.right_panel = None;
                let _ = self.cmd_tx.send(WaCommand::LeaveGroup { group_jid });
                return self.show_toast("Solicitação para sair do grupo enviada.".to_string());
            }
            Message::DismissToast(seq) => {
                if self.toast_seq == seq {
                    self.toast_message = None;
                }
            }
            // ---- Left Rail & WhatsApp Desktop Tabs ----
            Message::SelectRailSection(section) => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.open_message_menu = None;
                self.picker_open = false;
                self.rail_section = section;
                self.filter = filter_for_rail_section(section, self.filter);
                match section {
                    RailSection::Calls => {
                        self.reload_calls();
                        let _ = self.cmd_tx.send(WaCommand::RefreshCalls);
                    }
                    RailSection::Status => {
                        self.reload_statuses();
                        let _ = self.cmd_tx.send(WaCommand::RefreshStatuses);
                        return self.prefetch_unviewed_status_media();
                    }
                    RailSection::Channels => {
                        self.reload_channels();
                        let _ = self.cmd_tx.send(WaCommand::RefreshChannels);
                        if let Some(ch_jid) = self.selected_channel_jid.clone() {
                            self.load_channel_posts_from_db(&ch_jid);
                            self.loading_channel_posts.insert(ch_jid.clone());
                            let _ = self
                                .cmd_tx
                                .send(WaCommand::LoadChannelPosts { channel_jid: ch_jid });
                        }
                    }
                    RailSection::Communities => {
                        self.reload_communities();
                        let _ = self.cmd_tx.send(WaCommand::RefreshCommunities);
                    }
                    RailSection::Settings => {
                        self.media_cache_bytes =
                            link_preview::cache_dir_size_bytes(Path::new("media_cache"))
                                + link_preview::cache_dir_size_bytes(Path::new("avatars_cache"));
                        self.right_panel = None;
                    }
                    RailSection::Chats | RailSection::Archived => {}
                }
            }
            Message::CallsSearchChanged(val) => {
                self.calls_search = val;
            }
            Message::SelectCallEntry(call_id) => {
                self.selected_call_id = Some(call_id);
            }
            Message::OpenNewCallModal { is_video } => {
                self.new_call_modal = Some(NewCallModalState {
                    phone: String::new(),
                    is_video,
                });
            }
            Message::CloseNewCallModal => {
                self.new_call_modal = None;
            }
            Message::NewCallPhoneChanged(val) => {
                if let Some(modal) = &mut self.new_call_modal {
                    modal.phone = val;
                }
            }
            Message::ToggleNewCallVideo(is_video) => {
                if let Some(modal) = &mut self.new_call_modal {
                    modal.is_video = is_video;
                }
            }
            Message::SubmitNewCall => {
                if let Some(modal) = self.new_call_modal.take() {
                    if let Some(jid) = normalize_phone_to_jid(&modal.phone) {
                        let _ = self.cmd_tx.send(WaCommand::StartCall {
                            peer_jid: jid,
                            is_video: modal.is_video,
                        });
                        return self.show_toast("Iniciando ligação...".to_string());
                    } else {
                        self.new_call_modal = Some(modal);
                        return self.show_toast("Digite um número válido com DDI e DDD.".to_string());
                    }
                }
            }
            Message::StartCallWith { peer_jid, is_video } => {
                let _ = self
                    .cmd_tx
                    .send(WaCommand::StartCall { peer_jid, is_video });
                return self.show_toast(if is_video {
                    "Iniciando chamada de vídeo...".to_string()
                } else {
                    "Iniciando ligação de voz...".to_string()
                });
            }
            Message::CreateCallLink { is_video } => {
                let _ = self.cmd_tx.send(WaCommand::CreateCallLink { is_video });
                return self.show_toast("Gerando link de ligação...".to_string());
            }
            Message::DismissIncomingCall => {
                self.incoming_call = None;
            }
            Message::ChatFromCall(peer_jid) => {
                self.rail_section = RailSection::Chats;
                self.filter = ChatFilter::All;
                return self.update(Message::SelectChat(peer_jid));
            }
            Message::OpenStatusGroup(sender_jid) => {
                if let Some(mut old) = self.status_viewer.take() {
                    old.stop_video();
                }
                if let Some(group) = self
                    .status_groups
                    .iter()
                    .find(|g| g.sender_jid == sender_jid)
                {
                    let first_unviewed = group
                        .items
                        .iter()
                        .position(|i| !i.from_me && i.viewed_at.is_none())
                        .unwrap_or(0);
                    self.status_viewer = Some(StatusViewerState::new(sender_jid, first_unviewed));
                    let task = self.mark_current_status_viewed_and_fetch_media();
                    self.sync_status_viewer_video();
                    return task;
                }
            }
            Message::CloseStatusViewer => {
                if let Some(mut v) = self.status_viewer.take() {
                    v.stop_video();
                }
            }
            Message::StatusViewerNext => {
                return self.advance_status_viewer();
            }
            Message::StatusViewerPrev => {
                return self.prev_status_viewer();
            }
            Message::StatusTogglePause => {
                if let Some(v) = &mut self.status_viewer {
                    v.paused = !v.paused;
                    v.last_tick = Instant::now();
                    if let Some(player) = &mut v.video_player {
                        if player.is_playing() == v.paused {
                            player.toggle_play();
                        }
                    }
                }
            }
            Message::StatusToggleMute => {
                self.status_muted = !self.status_muted;
                if let Some(v) = &mut self.status_viewer
                    && let Some(player) = &mut v.video_player
                    && player.is_muted() != self.status_muted
                {
                    player.toggle_mute();
                }
            }
            Message::StatusReplyChanged(val) => {
                if let Some(v) = &mut self.status_viewer {
                    let was_empty = v.reply_text.is_empty();
                    v.reply_text = val;
                    let now_empty = v.reply_text.is_empty();
                    if now_empty && !was_empty {
                        v.last_tick = Instant::now();
                    }
                    if let Some(player) = &mut v.video_player {
                        let should_pause = v.paused || !now_empty;
                        if player.is_playing() == should_pause {
                            player.toggle_play();
                        }
                    }
                }
            }
            Message::StatusSendReply => {
                if let Some(v) = &mut self.status_viewer {
                    let reply_text = v.reply_text.trim().to_string();
                    if !reply_text.is_empty() {
                        let info = self
                            .status_groups
                            .iter()
                            .find(|g| g.sender_jid == v.sender_jid)
                            .and_then(|g| g.items.get(v.item_idx))
                            .map(|item| {
                                (
                                    item.id.clone(),
                                    item.sender_jid.clone(),
                                    item.body.clone(),
                                )
                            });
                        if let Some((status_id, sender_jid, status_body)) = info {
                            let _ = self.cmd_tx.send(WaCommand::ReplyToStatus {
                                status_id,
                                sender_jid,
                                status_body,
                                reply_text,
                            });
                            v.reply_text.clear();
                            v.last_tick = Instant::now();
                            if let Some(player) = &mut v.video_player
                                && !v.paused
                                && !player.is_playing()
                            {
                                player.toggle_play();
                            }
                            return self.show_toast("Resposta enviada!".to_string());
                        }
                    }
                }
            }
            Message::StatusReact(emoji) => {
                if let Some(v) = &self.status_viewer {
                    let info = self
                        .status_groups
                        .iter()
                        .find(|g| g.sender_jid == v.sender_jid)
                        .and_then(|g| g.items.get(v.item_idx))
                        .map(|item| (item.id.clone(), item.sender_jid.clone()));
                    if let Some((status_id, sender_jid)) = info {
                        let _ = self.cmd_tx.send(WaCommand::ReactToStatus {
                            status_id,
                            sender_jid,
                            emoji: emoji.clone(),
                        });
                        return self.show_toast(format!("Reagiu com {emoji}"));
                    }
                }
            }
            Message::StatusTick => {
                let mut should_advance = false;
                if let Some(v) = &mut self.status_viewer {
                    if v.paused || !v.reply_text.is_empty() {
                        v.last_tick = Instant::now();
                    } else {
                        let now = Instant::now();
                        let dt = now.saturating_duration_since(v.last_tick).as_secs_f64().min(0.25);
                        v.last_tick = now;

                        if let Some(player) = &mut v.video_player {
                            if let Some(frame) = player.poll_frame() {
                                v.current_frame = Some(image::Handle::from_rgba(
                                    frame.width,
                                    frame.height,
                                    frame.rgba,
                                ));
                            }
                            let dur = player.duration_secs();
                            if dur > 0.2 {
                                v.duration_secs = dur;
                            }
                            v.elapsed_secs = player.position_secs().max(v.elapsed_secs + dt);
                            if v.duration_secs > 0.2 && v.elapsed_secs >= v.duration_secs {
                                should_advance = true;
                            }
                        } else {
                            v.elapsed_secs += dt;
                            if v.elapsed_secs >= v.duration_secs.max(0.5) {
                                should_advance = true;
                            }
                        }
                    }
                }
                if should_advance {
                    return self.advance_status_viewer();
                }
            }
            Message::OpenTextStatusComposer => {
                self.status_composer = Some(StatusComposerState {
                    mode: StatusComposerMode::Text,
                    text_or_caption: String::new(),
                    bg_argb: STATUS_BG_COLORS[0],
                });
            }
            Message::PickStatusMedia => {
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            rfd::FileDialog::new()
                                .add_filter(
                                    "Foto ou vídeo",
                                    &["jpg", "jpeg", "png", "webp", "mp4", "mov", "webm"],
                                )
                                .pick_file()
                                .map(|p| p.to_string_lossy().to_string())
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    Message::StatusMediaPicked,
                );
            }
            Message::StatusMediaPicked(path) => {
                if let Some(file_path) = path {
                    let ext = Path::new(&file_path)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let is_video = matches!(ext.as_str(), "mp4" | "mov" | "webm" | "mkv");
                    self.status_composer = Some(StatusComposerState {
                        mode: StatusComposerMode::Media {
                            file_path: file_path.clone(),
                            is_video,
                        },
                        text_or_caption: String::new(),
                        bg_argb: STATUS_BG_COLORS[0],
                    });
                    if !is_video {
                        return self.queue_media_decodes(vec![(
                            file_path,
                            MAX_INLINE_IMAGE_DECODE_SIDE,
                        )]);
                    }
                }
            }
            Message::StatusComposerTextChanged(val) => {
                if let Some(comp) = &mut self.status_composer {
                    comp.text_or_caption = val;
                }
            }
            Message::StatusComposerBgSelected(argb) => {
                if let Some(comp) = &mut self.status_composer {
                    comp.bg_argb = argb;
                }
            }
            Message::CloseStatusComposer => {
                self.status_composer = None;
            }
            Message::SubmitStatusComposer => {
                if let Some(comp) = self.status_composer.take() {
                    match comp.mode {
                        StatusComposerMode::Text => {
                            let body = comp.text_or_caption.trim().to_string();
                            if body.is_empty() {
                                self.status_composer = Some(comp);
                                return self
                                    .show_toast("Escreva um texto para o status.".to_string());
                            }
                            let _ = self.cmd_tx.send(WaCommand::PostTextStatus {
                                text: body,
                                bg_argb: comp.bg_argb,
                            });
                            return self.show_toast("Publicando status de texto...".to_string());
                        }
                        StatusComposerMode::Media {
                            file_path,
                            is_video,
                        } => {
                            let caption = {
                                let t = comp.text_or_caption.trim();
                                if t.is_empty() {
                                    None
                                } else {
                                    Some(t.to_string())
                                }
                            };
                            let _ = self.cmd_tx.send(WaCommand::PostMediaStatus {
                                file_path,
                                is_video,
                                caption,
                            });
                            return self.show_toast("Publicando status de mídia...".to_string());
                        }
                    }
                }
            }
            Message::ChannelsSearchChanged(val) => {
                self.channels_search = val;
            }
            Message::SelectChannel(channel_jid) => {
                self.selected_channel_jid = Some(channel_jid.clone());
                self.load_channel_posts_from_db(&channel_jid);
                self.loading_channel_posts.insert(channel_jid.clone());
                let _ = self.cmd_tx.send(WaCommand::LoadChannelPosts {
                    channel_jid: channel_jid.clone(),
                });
                let decode_targets = self.request_channel_media_if_needed(&channel_jid);
                return self.queue_media_decodes(decode_targets);
            }
            Message::ChannelReactPost {
                channel_jid,
                server_id,
                post_id,
                emoji,
            } => {
                let mut send_emoji = emoji.clone();
                if let Some(posts) = self.channel_posts.get_mut(&channel_jid)
                    && let Some(post) = posts.iter_mut().find(|p| p.id == post_id)
                {
                    let prev = post.my_reaction.clone();
                    if prev.as_deref() == Some(emoji.as_str()) {
                        // Toggle off
                        send_emoji.clear();
                        post.my_reaction = None;
                        if let Some(entry) = post.reactions.iter_mut().find(|(e, _)| e == &emoji) {
                            entry.1 = entry.1.saturating_sub(1);
                        }
                        post.reactions.retain(|(_, c)| *c > 0);
                    } else {
                        if let Some(old_em) = prev {
                            if let Some(entry) = post.reactions.iter_mut().find(|(e, _)| e == &old_em) {
                                entry.1 = entry.1.saturating_sub(1);
                            }
                            post.reactions.retain(|(_, c)| *c > 0);
                        }
                        post.my_reaction = Some(emoji.clone());
                        if let Some(entry) = post.reactions.iter_mut().find(|(e, _)| e == &emoji) {
                            entry.1 = entry.1.saturating_add(1);
                        } else {
                            post.reactions.push((emoji.clone(), 1));
                        }
                    }
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.update_channel_post_reaction(
                            &channel_jid,
                            &post_id,
                            post.my_reaction.as_deref(),
                            &post.reactions,
                        );
                    }
                }
                let _ = self.cmd_tx.send(WaCommand::ReactChannelPost {
                    channel_jid,
                    server_id,
                    post_id,
                    emoji: send_emoji,
                });
            }
            Message::OpenFollowChannelModal => {
                self.follow_channel_modal = Some(FollowChannelModalState {
                    input: String::new(),
                });
            }
            Message::CloseFollowChannelModal => {
                self.follow_channel_modal = None;
            }
            Message::FollowChannelInputChanged(val) => {
                if let Some(modal) = &mut self.follow_channel_modal {
                    modal.input = val;
                }
            }
            Message::SubmitFollowChannel => {
                if let Some(modal) = self.follow_channel_modal.take() {
                    let trimmed = modal.input.trim().to_string();
                    if trimmed.is_empty() {
                        self.follow_channel_modal = Some(modal);
                        return self.show_toast(
                            "Informe o link, código de convite ou JID do canal.".to_string(),
                        );
                    }
                    let _ = self.cmd_tx.send(WaCommand::FollowChannel {
                        jid_or_code: trimmed,
                    });
                    return self.show_toast("Seguindo canal...".to_string());
                }
            }
            Message::ToggleChannelMute { channel_jid, muted } => {
                if let Some(ch) = self.channels.iter_mut().find(|c| c.jid == channel_jid) {
                    ch.is_muted = muted;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                    let _ = store.set_channel_muted(&channel_jid, muted);
                }
                let _ = self
                    .cmd_tx
                    .send(WaCommand::ToggleChannelMute { channel_jid, muted });
            }
            Message::LeaveChannel(channel_jid) => {
                if self.selected_channel_jid.as_deref() == Some(channel_jid.as_str()) {
                    self.selected_channel_jid = None;
                }
                self.channels.retain(|c| c.jid != channel_jid);
                self.channel_posts.remove(&channel_jid);
                let _ = self.cmd_tx.send(WaCommand::LeaveChannel { channel_jid });
                return self.show_toast("Você deixou de seguir o canal.".to_string());
            }
            Message::SelectCommunity(community_jid) => {
                self.selected_community_jid = Some(community_jid);
            }
            Message::OpenCreateCommunityModal => {
                self.create_community_modal = Some(CreateCommunityModalState {
                    name: String::new(),
                    description: String::new(),
                });
            }
            Message::CloseCreateCommunityModal => {
                self.create_community_modal = None;
            }
            Message::CommunityNameChanged(val) => {
                if let Some(modal) = &mut self.create_community_modal {
                    modal.name = val;
                }
            }
            Message::CommunityDescriptionChanged(val) => {
                if let Some(modal) = &mut self.create_community_modal {
                    modal.description = val;
                }
            }
            Message::SubmitCreateCommunity => {
                if let Some(modal) = self.create_community_modal.take() {
                    let name = modal.name.trim().to_string();
                    if name.is_empty() {
                        self.create_community_modal = Some(modal);
                        return self
                            .show_toast("Informe o nome da comunidade.".to_string());
                    }
                    let description = {
                        let d = modal.description.trim();
                        if d.is_empty() {
                            None
                        } else {
                            Some(d.to_string())
                        }
                    };
                    let _ = self
                        .cmd_tx
                        .send(WaCommand::CreateCommunity { name, description });
                    return self.show_toast("Criando comunidade...".to_string());
                }
            }
            Message::JoinCommunitySubgroup {
                community_jid,
                subgroup_jid,
            } => {
                let _ = self.cmd_tx.send(WaCommand::JoinCommunitySubgroup {
                    community_jid,
                    subgroup_jid,
                });
                return self.show_toast("Entrando no grupo da comunidade...".to_string());
            }
            Message::OpenChatFromCommunity(chat_jid) => {
                self.rail_section = RailSection::Chats;
                self.filter = ChatFilter::All;
                return self.update(Message::SelectChat(chat_jid));
            }
        }
        Task::none()
    }

    fn open_send_preview_for_path(
        &mut self,
        file_path: String,
        kind: SendPreviewKind,
        default_gif: bool,
    ) {
        let file_name = file_name_from_path(&file_path);
        let file_size = std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
        let preview_handle = if matches!(kind, SendPreviewKind::Image | SendPreviewKind::Sticker)
            && is_previewable_image_path(&file_path)
        {
            Some(image::Handle::from_path(&file_path))
        } else {
            None
        };
        self.send_preview = Some(SendPreviewState {
            kind,
            file_path,
            file_name,
            file_size,
            caption: String::new(),
            gif_playback: default_gif,
            preview_handle,
        });
    }

    fn send_composing_if_needed(&mut self) {
        if let Some(chat_jid) = self.selected_chat.clone() {
            if !self.draft.trim().is_empty() {
                let should_send = self
                    .last_composing_sent
                    .get(&chat_jid)
                    .map(|t| t.elapsed() >= Duration::from_secs(COMPOSING_THROTTLE_SECS))
                    .unwrap_or(true);
                if should_send {
                    self.last_composing_sent
                        .insert(chat_jid.clone(), Instant::now());
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid,
                        state: ChatActivityKind::Composing,
                    });
                }
            } else if self.last_composing_sent.remove(&chat_jid).is_some() {
                let _ = self.cmd_tx.send(WaCommand::SendChatState {
                    chat_jid,
                    state: ChatActivityKind::Paused,
                });
            }
        }
    }

    fn update_mention_query(&mut self) {
        let is_group = self
            .selected_chat
            .as_deref()
            .is_some_and(|j| j.ends_with("@g.us"));
        if !is_group || self.group_mention_participants.is_empty() {
            self.mention_query = None;
            return;
        }
        let before = extract_text_before_cursor(&self.draft_editor);
        let parsed = extract_mention_query(&before);
        if let Some((_, ref q)) = parsed {
            if self.mention_dismissed_for.as_deref() == Some(q.as_str()) {
                self.mention_query = None;
                return;
            }
            self.mention_dismissed_for = None;
        } else {
            self.mention_dismissed_for = None;
        }
        self.mention_query = parsed;
    }

    fn queue_link_previews_for_active_chat(&mut self) -> Task<Message> {
        let Some(chat_jid) = self.selected_chat.clone() else {
            return Task::none();
        };
        let Some(msgs) = self.messages_by_chat.get(&chat_jid) else {
            return Task::none();
        };
        let mut urls = Vec::new();
        for msg in msgs.iter().rev() {
            if msg.is_deleted {
                continue;
            }
            if let Some(url) = formatting::extract_first_url(&msg.body)
                && !self.link_previews.contains_key(&url)
                && !self.fetching_link_previews.contains(&url)
                && !urls.contains(&url)
            {
                urls.push(url);
                if urls.len() >= MAX_LINK_PREVIEWS_PER_CHAT {
                    break;
                }
            }
        }
        if urls.is_empty() {
            return Task::none();
        }
        let mut tasks = Vec::new();
        for url in urls {
            self.fetching_link_previews.insert(url.clone());
            tasks.push(Task::perform(
                async move {
                    let data = link_preview::fetch_link_preview(url.clone()).await;
                    (url, data)
                },
                |(url, data)| Message::LinkPreviewLoaded { url, data },
            ));
        }
        Task::batch(tasks)
    }

    fn load_recent_stickers_and_decode(&mut self) -> Task<Message> {
        let items = self
            .storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .and_then(|s| s.load_recent_stickers(RECENT_STICKERS_LIMIT).ok())
            .unwrap_or_default();
        let targets: Vec<(String, u32)> = items
            .iter()
            .map(|s| (s.local_path.clone(), 120))
            .collect();
        self.recent_stickers = items;
        self.queue_media_decodes(targets)
    }

    fn jump_to_message_in_active_chat(&mut self, msg_id: &str) -> Task<Message> {
        let Some(chat_jid) = self.selected_chat.clone() else {
            return Task::none();
        };
        let Some(list) = self.messages_by_chat.get(&chat_jid) else {
            return Task::none();
        };
        let Some(raw_offset_y) = compute_quote_jump_offset(list, msg_id) else {
            return self.show_toast("Mensagem citada não encontrada no histórico carregado.".to_string());
        };
        let offset_y = if raw_offset_y > 0.0 && raw_offset_y < 1.0 {
            (raw_offset_y - 0.04).clamp(0.0, 1.0)
        } else {
            raw_offset_y
        };
        self.highlight_seq = self.highlight_seq.wrapping_add(1);
        let seq = self.highlight_seq;
        self.highlighted_message_id = Some(msg_id.to_string());
        self.chat_scrolled_up = offset_y > 0.015;
        let scroll_task = iced::widget::operation::snap_to(
            chat_scroll_id(),
            scrollable::RelativeOffset {
                x: 0.0,
                y: offset_y,
            },
        );
        let clear_task = Task::perform(
            async move {
                tokio::time::sleep(Duration::from_millis(2000)).await;
                seq
            },
            Message::ClearMessageHighlight,
        );
        Task::batch([scroll_task, clear_task])
    }

    fn clear_chat_transient_ui(&mut self) {
        self.open_message_menu = None;
        self.chat_header_menu_open = false;
        self.attach_menu_open = false;
        self.chat_context_menu = None;
        self.picker_open = false;
        self.mention_query = None;
        self.mention_dismissed_for = None;
        self.show_chat_search = false;
        self.chat_search_query.clear();
        self.chat_search_match_idx = 0;
        self.open_group_member_menu = None;
        self.selection_mode = false;
        self.selected_messages.clear();
        self.replying_to = None;
        self.editing_target = None;
        self.editing_group_subject = None;
        self.editing_group_description = None;
        self.confirm_leave_group_jid = None;
        self.chat_confirm_modal = None;
        self.create_poll_modal = None;
        self.send_preview = None;
        self.is_dragging_file = false;
        if let Some(mut modal) = self.video_modal.take() {
            modal.player.stop();
        }
        if let Some(mut audio) = self.audio_player.take() {
            audio.player.stop();
        }
        if let Some(rec) = self.voice_recorder.take() {
            rec.cancel();
        }
        self.right_panel = None;
        self.previous_right_panel = None;
        self.photo_lightbox = None;
        self.media_lightbox = None;
    }

    fn jump_to_chat_search_match(&mut self) -> Task<Message> {
        let Some(jid) = self.selected_chat.as_deref() else {
            return Task::none();
        };
        let matches = self
            .messages_by_chat
            .get(jid)
            .map(|msgs| in_chat_search_matches(msgs, &self.chat_search_query))
            .unwrap_or_default();
        if matches.is_empty() {
            self.chat_search_match_idx = 0;
            self.highlighted_message_id = None;
            return Task::none();
        }
        let idx = self.chat_search_match_idx.min(matches.len() - 1);
        self.chat_search_match_idx = idx;
        let target_id = matches[idx].clone();
        self.jump_to_message_in_active_chat(&target_id)
    }

    fn collect_chat_image_gallery(
        &self,
        initial_path: &str,
        initial_caption: &Option<String>,
        initial_name: &str,
    ) -> Vec<(String, Option<String>, String)> {
        let mut gallery = Vec::new();
        if let Some(jid) = self.selected_chat.as_deref()
            && let Some(msgs) = self.messages_by_chat.get(jid)
        {
            for m in msgs {
                if m.is_deleted {
                    continue;
                }
                if let Some(ref media) = m.media
                    && media.kind == ChatMediaKind::Image
                    && media.download_state == MediaDownloadState::Ready
                    && let Some(ref lp) = media.local_path
                    && !lp.is_empty()
                {
                    let fname = media
                        .file_name
                        .clone()
                        .unwrap_or_else(|| file_name_from_path(lp));
                    gallery.push((lp.clone(), media.caption.clone(), fname));
                }
            }
        }
        if !gallery.iter().any(|(p, _, _)| p == initial_path) {
            gallery.push((
                initial_path.to_string(),
                initial_caption.clone(),
                initial_name.to_string(),
            ));
        }
        gallery
    }

    fn advance_status_viewer(&mut self) -> Task<Message> {
        let current = self
            .status_viewer
            .as_ref()
            .map(|v| (v.sender_jid.clone(), v.item_idx));
        if let Some(mut old) = self.status_viewer.take() {
            old.stop_video();
        }
        if let Some((sender_jid, item_idx)) = current
            && let Some(g_pos) = self
                .status_groups
                .iter()
                .position(|g| g.sender_jid == sender_jid)
        {
            let items_len = self.status_groups[g_pos].items.len();
            if item_idx + 1 < items_len {
                self.status_viewer = Some(StatusViewerState::new(sender_jid, item_idx + 1));
                let task = self.mark_current_status_viewed_and_fetch_media();
                self.sync_status_viewer_video();
                return task;
            } else if g_pos + 1 < self.status_groups.len() {
                let next_jid = self.status_groups[g_pos + 1].sender_jid.clone();
                self.status_viewer = Some(StatusViewerState::new(next_jid, 0));
                let task = self.mark_current_status_viewed_and_fetch_media();
                self.sync_status_viewer_video();
                return task;
            }
        }
        Task::none()
    }

    fn prev_status_viewer(&mut self) -> Task<Message> {
        let current = self
            .status_viewer
            .as_ref()
            .map(|v| (v.sender_jid.clone(), v.item_idx));
        if let Some((sender_jid, item_idx)) = current
            && let Some(g_pos) = self
                .status_groups
                .iter()
                .position(|g| g.sender_jid == sender_jid)
        {
            if let Some(mut old) = self.status_viewer.take() {
                old.stop_video();
            }
            if item_idx > 0 {
                self.status_viewer = Some(StatusViewerState::new(sender_jid, item_idx - 1));
            } else if g_pos > 0 {
                let prev_group = &self.status_groups[g_pos - 1];
                let last_idx = prev_group.items.len().saturating_sub(1);
                self.status_viewer = Some(StatusViewerState::new(
                    prev_group.sender_jid.clone(),
                    last_idx,
                ));
            } else {
                self.status_viewer = Some(StatusViewerState::new(sender_jid, 0));
            }
            let task = self.mark_current_status_viewed_and_fetch_media();
            self.sync_status_viewer_video();
            return task;
        }
        Task::none()
    }

    fn sync_status_viewer_video(&mut self) {
        let Some(viewer) = self.status_viewer.as_ref() else {
            return;
        };
        let target = self
            .status_groups
            .iter()
            .find(|g| g.sender_jid == viewer.sender_jid)
            .and_then(|g| g.items.get(viewer.item_idx))
            .and_then(|item| {
                if item.kind == StatusMediaKind::Video {
                    item.media_path
                        .as_deref()
                        .filter(|p| !p.is_empty() && Path::new(p).exists())
                        .map(ToOwned::to_owned)
                } else {
                    None
                }
            });
        let Some(video_path) = target else {
            return;
        };
        let already_open = self
            .status_viewer
            .as_ref()
            .is_some_and(|v| v.video_path.as_deref() == Some(video_path.as_str()) && v.video_player.is_some());
        if already_open {
            return;
        }
        let muted = self.status_muted;
        if let Some(v) = &mut self.status_viewer {
            v.stop_video();
            if let Ok(mut player) = VideoPlayer::open(Path::new(&video_path), false) {
                if player.is_muted() != muted {
                    player.toggle_mute();
                }
                let dur = player.duration_secs();
                v.duration_secs = if dur > 0.2 { dur } else { STATUS_DEFAULT_SECS };
                v.elapsed_secs = 0.0;
                v.last_tick = Instant::now();
                v.current_frame = player
                    .poll_frame()
                    .map(|f| image::Handle::from_rgba(f.width, f.height, f.rgba));
                if (v.paused || !v.reply_text.is_empty()) && player.is_playing() {
                    player.toggle_play();
                }
                v.video_player = Some(player);
                v.video_path = Some(video_path);
            }
        }
    }

    fn request_channel_media_if_needed(&mut self, channel_jid: &str) -> Vec<(String, u32)> {
        let mut decode_targets: Vec<(String, u32)> = Vec::new();
        let mut to_download: Vec<String> = Vec::new();
        if let Some(posts) = self.channel_posts.get(channel_jid) {
            for p in posts {
                if let Some(ref lp) = p.local_path
                    && !lp.is_empty()
                {
                    if matches!(p.media_kind, Some(ChatMediaKind::Image)) {
                        decode_targets.push((lp.clone(), MAX_INLINE_IMAGE_DECODE_SIDE));
                    }
                } else if p.direct_path.as_deref().is_some_and(|d| !d.is_empty())
                    && matches!(p.media_kind, Some(ChatMediaKind::Image | ChatMediaKind::Video))
                    && self.requested_channel_media.insert(p.id.clone())
                {
                    to_download.push(p.id.clone());
                }
                if let Some(ref tp) = p.thumb_path
                    && !tp.is_empty()
                    && p.local_path.as_deref() != Some(tp.as_str())
                {
                    decode_targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
                }
            }
        }
        for post_id in to_download {
            let _ = self.cmd_tx.send(WaCommand::DownloadChannelMedia {
                channel_jid: channel_jid.to_string(),
                post_id,
            });
        }
        decode_targets
    }

    fn find_message_in_selected(&self, msg_id: &str) -> Option<&ChatMessage> {
        let jid = self.selected_chat.as_deref()?;
        self.messages_by_chat
            .get(jid)?
            .iter()
            .find(|m| m.id == msg_id)
    }

    fn selected_messages_ordered(&self) -> Vec<&ChatMessage> {
        let Some(jid) = self.selected_chat.as_deref() else {
            return Vec::new();
        };
        let Some(msgs) = self.messages_by_chat.get(jid) else {
            return Vec::new();
        };
        msgs.iter()
            .filter(|m| self.selected_messages.contains(&m.id))
            .collect()
    }

    fn handle_wa_event(&mut self, event: WaEvent) -> Task<Message> {
        match event {
            WaEvent::StatusChanged(status) => {
                if matches!(status, ConnectionStatus::Connected) {
                    self.qr_data = None;
                    if matches!(self.banner, Some((_, true))) {
                        self.banner = None;
                    }
                    let _ = self.cmd_tx.send(WaCommand::RefreshCalls);
                    let _ = self.cmd_tx.send(WaCommand::RefreshStatuses);
                    let _ = self.cmd_tx.send(WaCommand::RefreshChannels);
                    let _ = self.cmd_tx.send(WaCommand::RefreshCommunities);
                }
                self.status = status;
            }
            WaEvent::QrCode(code) => match qr_code::Data::new(&code) {
                Ok(data) => {
                    self.qr_data = Some(data);
                    self.status = ConnectionStatus::AwaitingQr;
                }
                Err(e) => {
                    self.banner = Some((format!("Falha ao gerar QR Code: {e}"), true));
                }
            },
            WaEvent::IncomingMessage {
                message,
                chat_name,
                is_group,
            } => {
                let chat_jid = message.chat_jid.clone();
                let is_selected = self.selected_chat.as_deref() == Some(chat_jid.as_str());
                let from_me = message.from_me;
                let preview = message.body.clone();
                let ts = message.timestamp;
                let sender_name = if from_me {
                    Some("Você".to_string())
                } else if is_group {
                    Some(message.sender_name.clone())
                } else {
                    None
                };

                if let Some(ref media) = message.media {
                    self.cache_media_info_handles(media);
                }
                self.push_message(message);
                self.upsert_chat_in_memory(
                    &chat_jid,
                    chat_name.as_deref(),
                    &preview,
                    sender_name.as_deref(),
                    from_me,
                    message_status_for_event(from_me),
                    ts,
                    !from_me && !is_selected,
                    is_group,
                );

                if is_selected && !from_me {
                    if self.chat_scrolled_up {
                        self.unread_below_count += 1;
                    }
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.mark_chat_read(&chat_jid);
                    }
                    if self.window_focused {
                        let _ = self.cmd_tx.send(WaCommand::MarkChatRead {
                            chat_jid: chat_jid.clone(),
                        });
                    }
                }
                if !from_me && !is_group {
                    self.typing_expiry.remove(&chat_jid);
                    if matches!(
                        self.presences.get(&chat_jid),
                        Some(ChatPresenceStatus::Typing(_) | ChatPresenceStatus::Recording(_))
                    ) {
                        self.presences.remove(&chat_jid);
                    }
                }
                if !from_me && !self.window_focused {
                    let chat_is_muted = self
                        .chats
                        .iter()
                        .find(|c| c.jid == chat_jid)
                        .map(|c| c.is_muted)
                        .unwrap_or(false);
                    if !chat_is_muted {
                        let title = self
                            .chats
                            .iter()
                            .find(|c| c.jid == chat_jid)
                            .map(|c| c.name.as_str())
                            .or(chat_name.as_deref())
                            .unwrap_or("Nova mensagem");
                        let notif_body = if is_group
                            && let Some(ref sname) = sender_name
                        {
                            format!("{sname}: {preview}")
                        } else {
                            preview.clone()
                        };
                        if self.settings.notifications_enabled {
                            notify::notify_incoming_message(title, &notif_body);
                            if self.settings.sound_enabled {
                                notify::play_notification_chime();
                            }
                        }
                    }
                }
                if is_selected {
                    self.maybe_auto_download_active_chat();
                    return Task::batch([
                        self.queue_media_decodes_for_active_chat(),
                        self.queue_animated_stickers_for_active_chat(),
                    ]);
                }
            }
            WaEvent::MessageSent(message) => {
                let chat_jid = message.chat_jid.clone();
                let preview = message.body.clone();
                let ts = message.timestamp;
                let msg_status = message.status;
                let is_group = chat_jid.ends_with("@g.us");

                if let Some(ref media) = message.media {
                    self.cache_media_info_handles(media);
                }
                self.push_message(message);
                self.upsert_chat_in_memory(
                    &chat_jid,
                    None,
                    &preview,
                    if is_group { Some("Você") } else { None },
                    true,
                    msg_status,
                    ts,
                    false,
                    is_group,
                );
                if matches!(self.banner, Some((_, true))) {
                    self.banner = None;
                }
                if self.selected_chat.as_deref() == Some(chat_jid.as_str()) {
                    return Task::batch([
                        self.queue_media_decodes_for_active_chat(),
                        self.queue_animated_stickers_for_active_chat(),
                    ]);
                }
            }
            WaEvent::MessagesDeletedForMe {
                chat_jid,
                message_ids,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    list.retain(|m| !message_ids.contains(&m.id));
                }
                for id in &message_ids {
                    self.selected_messages.remove(id);
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(chats) = store.load_chats()
                {
                    self.chats = chats;
                }
            }
            WaEvent::MessageRevoked {
                chat_jid,
                message_id,
                by_me,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.is_deleted = true;
                    msg.from_me = by_me;
                    msg.body.clear();
                    msg.quoted_id = None;
                    msg.quoted_sender = None;
                    msg.quoted_body = None;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(chats) = store.load_chats()
                {
                    self.chats = chats;
                }
            }
            WaEvent::MessagesForwarded { count, targets } => {
                let msg_label = if count == 1 {
                    "Mensagem encaminhada"
                } else {
                    "Mensagens encaminhadas"
                };
                let dst_label = if targets == 1 {
                    "1 conversa"
                } else {
                    "várias conversas"
                };
                self.banner = Some((format!("{msg_label} para {dst_label}."), false));
            }
            WaEvent::MessageStatusUpdated {
                chat_jid,
                message_id,
                status,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.status = status;
                }
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid)
                    && chat.last_from_me
                {
                    if let Some(last) = self
                        .messages_by_chat
                        .get(&chat_jid)
                        .and_then(|v| v.last())
                        && last.id == message_id
                    {
                        chat.last_message_status = status;
                    }
                }
                if let Some(RightPanel::MessageInfo(info)) = &mut self.right_panel
                    && info.message_id == message_id
                    && let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(receipts) = store.load_message_receipts(&message_id)
                {
                    info.receipts = receipts;
                }
            }
            WaEvent::ChatMessagesStatusUpgraded {
                chat_jid,
                up_to_timestamp,
                min_status,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    for msg in list.iter_mut() {
                        if msg.from_me && msg.timestamp <= up_to_timestamp && msg.status < min_status
                        {
                            msg.status = min_status;
                        }
                    }
                }
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid)
                    && chat.last_from_me
                    && chat.last_timestamp <= up_to_timestamp
                    && chat.last_message_status < min_status
                {
                    chat.last_message_status = min_status;
                }
            }
            WaEvent::ContactProfileLoaded(profile) => {
                let decode_task = self.queue_media_decodes_for_shared(&profile.shared);
                if let Some(RightPanel::ContactProfile {
                    data,
                    loading,
                    ..
                }) = &mut self.right_panel
                    && (data.jid == profile.jid
                        || self
                            .storage
                            .as_ref()
                            .and_then(|s| s.lock().ok())
                            .map(|s| s.contact_aliases_for_jid(&data.jid).contains(&profile.jid))
                            .unwrap_or(false))
                {
                    *data = profile;
                    *loading = false;
                }
                return decode_task;
            }
            WaEvent::GroupInfoLoaded(info) => {
                let decode_task = self.queue_media_decodes_for_shared(&info.shared);
                if let Some(RightPanel::GroupInfo { data, loading, .. }) = &mut self.right_panel
                    && data.jid == info.jid
                {
                    *data = info;
                    *loading = false;
                }
                return decode_task;
            }
            WaEvent::FullPhotoLoaded { jid, path } => {
                if let Some(ref p) = path {
                    self.full_photo_handles
                        .insert(jid.clone(), (p.clone(), image::Handle::from_path(p)));
                }
                if let Some(lb) = &mut self.photo_lightbox
                    && lb.jid == jid
                {
                    if path.is_some() {
                        lb.full_path = path;
                    }
                    lb.loading = false;
                }
            }
            WaEvent::HistorySynced | WaEvent::ChatsRefreshed => {
                let mut chats_changed = false;
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(chats) = store.load_chats()
                    && chats != self.chats
                {
                    self.chats = chats;
                    chats_changed = true;
                }
                if chats_changed {
                    self.refresh_avatar_handles();
                }
                if let Some(selected) = self.selected_chat.clone() {
                    let prev_msgs = self.messages_by_chat.get(&selected).cloned();
                    let new_msgs = self
                        .storage
                        .as_ref()
                        .and_then(|s| s.lock().ok())
                        .and_then(|store| store.load_messages(&selected, MESSAGE_LOAD_LIMIT).ok());
                    if let Some(msgs) = new_msgs {
                        let msgs_changed = prev_msgs.as_deref() != Some(msgs.as_slice());
                        if msgs_changed {
                            self.messages_by_chat.insert(selected, msgs);
                            self.maybe_auto_download_active_chat();
                            return Task::batch([
                                self.queue_media_decodes_for_active_chat(),
                                self.queue_animated_stickers_for_active_chat(),
                            ]);
                        }
                    }
                }
            }
            WaEvent::AvatarUpdated { jid, path } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                    chat.avatar_path = path.clone();
                }
                if let Some(p) = path {
                    let handle = match decode_circular_avatar_to_rgba(&p, EXTRA_AVATAR_RGBA_SIZE) {
                        Ok((w, h, rgba)) => image::Handle::from_rgba(w, h, rgba),
                        Err(_) => image::Handle::from_path(&p),
                    };
                    self.avatar_handles
                        .insert(jid.clone(), (p.clone(), handle.clone()));
                    self.sender_avatars
                        .insert(jid.clone(), (p.clone(), handle.clone()));
                    self.extra_avatar_handles.insert(jid, (p, handle));
                } else {
                    self.avatar_handles.remove(&jid);
                    self.sender_avatars.remove(&jid);
                    self.extra_avatar_handles.remove(&jid);
                }
            }
            WaEvent::SenderAvatarUpdated { jids, path } => {
                let handle = image::Handle::from_path(&path);
                for j in jids {
                    if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == j) {
                        chat.avatar_path = Some(path.clone());
                        self.avatar_handles
                            .insert(j.clone(), (path.clone(), handle.clone()));
                    }
                    self.sender_avatars.insert(j, (path.clone(), handle.clone()));
                }
            }
            WaEvent::ChatOpened(chat) => {
                let jid = chat.jid.clone();
                if !self.chats.iter().any(|c| c.jid == jid) {
                    self.chats.insert(0, chat);
                    self.sort_chats();
                }
                self.selected_chat = Some(jid.clone());
                if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                    self.rail_section = section_for_chat_filter(self.filter);
                }
                self.load_messages_for(&jid);
                self.banner = None;
                self.maybe_auto_download_active_chat();
                return Task::batch([
                    self.queue_media_decodes_for_active_chat(),
                    self.queue_animated_stickers_for_active_chat(),
                    snap_chat_to_bottom(),
                ]);
            }
            WaEvent::MediaStateUpdated {
                chat_jid,
                message_id,
                media,
            } => {
                let mut decode_targets = Vec::new();
                collect_media_decode_targets(&media, &mut decode_targets);

                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.media = Some(media.clone());
                }

                match &mut self.right_panel {
                    Some(RightPanel::ContactProfile { data, .. }) => {
                        if let Some(item) = data
                            .shared
                            .media
                            .iter_mut()
                            .find(|i| i.message_id == message_id)
                        {
                            if media.thumb_path.is_some() {
                                item.thumb_path = media.thumb_path.clone();
                            }
                            if media.local_path.is_some() {
                                item.local_path = media.local_path.clone();
                            }
                            if media.duration_secs.is_some() {
                                item.duration_secs = media.duration_secs;
                            }
                        }
                        if let Some(item) = data
                            .shared
                            .documents
                            .iter_mut()
                            .find(|i| i.message_id == message_id)
                        {
                            if media.local_path.is_some() {
                                item.local_path = media.local_path.clone();
                            }
                            if media.file_name.is_some() {
                                item.file_name = media.file_name.clone();
                            }
                            if media.file_length.is_some() {
                                item.file_length = media.file_length;
                            }
                        }
                    }
                    Some(RightPanel::GroupInfo { data, .. }) => {
                        if let Some(item) = data
                            .shared
                            .media
                            .iter_mut()
                            .find(|i| i.message_id == message_id)
                        {
                            if media.thumb_path.is_some() {
                                item.thumb_path = media.thumb_path.clone();
                            }
                            if media.local_path.is_some() {
                                item.local_path = media.local_path.clone();
                            }
                            if media.duration_secs.is_some() {
                                item.duration_secs = media.duration_secs;
                            }
                        }
                        if let Some(item) = data
                            .shared
                            .documents
                            .iter_mut()
                            .find(|i| i.message_id == message_id)
                        {
                            if media.local_path.is_some() {
                                item.local_path = media.local_path.clone();
                            }
                            if media.file_name.is_some() {
                                item.file_name = media.file_name.clone();
                            }
                            if media.file_length.is_some() {
                                item.file_length = media.file_length;
                            }
                        }
                    }
                    _ => {}
                }

                let mut tasks = Vec::new();
                if !decode_targets.is_empty() {
                    tasks.push(self.queue_media_decodes(decode_targets));
                }
                if media.kind == ChatMediaKind::Sticker
                    && media.is_animated
                    && media.download_state == MediaDownloadState::Ready
                    && self.selected_chat.as_deref() == Some(chat_jid.as_str())
                {
                    tasks.push(self.queue_animated_stickers_for_active_chat());
                }
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }
            WaEvent::OlderHistoryLoaded {
                chat_jid,
                requested,
            } => {
                self.loading_older_history.remove(&chat_jid);
                if self.selected_chat.as_deref() == Some(chat_jid.as_str()) {
                    self.load_messages_for(&chat_jid);
                    return self.queue_media_decodes_for_active_chat();
                }
                if !requested {
                    self.banner = Some((
                        "Não há mais mensagens anteriores disponíveis para carregar.".to_string(),
                        false,
                    ));
                }
            }
            WaEvent::ReactionsUpdated {
                chat_jid,
                message_id,
                reactions,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.reactions = reactions;
                }
            }
            WaEvent::MessageEdited {
                chat_jid,
                message_id,
                new_body,
                edited_at,
            } => {
                let mut is_last = false;
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    if let Some(last) = list.last() {
                        is_last = last.id == message_id;
                    }
                    if let Some(msg) = list.iter_mut().find(|m| m.id == message_id) {
                        msg.body = new_body.clone();
                        msg.is_edited = true;
                        msg.edited_at = Some(edited_at);
                    }
                }
                if is_last && let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.last_message = new_body;
                }
            }
            WaEvent::PresenceUpdated {
                jid,
                online,
                last_seen,
            } => {
                let bare = strip_device_suffix(&jid);
                let typing_active = self
                    .typing_expiry
                    .get(&bare)
                    .is_some_and(|exp| *exp > Instant::now());
                if !typing_active {
                    let status = if online {
                        ChatPresenceStatus::Online
                    } else {
                        ChatPresenceStatus::Offline(last_seen)
                    };
                    self.presences.insert(bare, status);
                }
            }
            WaEvent::ChatStateUpdated {
                chat_jid,
                sender_name,
                state,
            } => {
                let bare = strip_device_suffix(&chat_jid);
                match state {
                    ChatActivityKind::Composing => {
                        self.presences
                            .insert(bare.clone(), ChatPresenceStatus::Typing(sender_name));
                        self.typing_expiry
                            .insert(bare, Instant::now() + Duration::from_secs(TYPING_EXPIRY_SECS));
                    }
                    ChatActivityKind::Recording => {
                        self.presences
                            .insert(bare.clone(), ChatPresenceStatus::Recording(sender_name));
                        self.typing_expiry
                            .insert(bare, Instant::now() + Duration::from_secs(TYPING_EXPIRY_SECS));
                    }
                    ChatActivityKind::Paused => {
                        self.typing_expiry.remove(&bare);
                        if matches!(
                            self.presences.get(&bare),
                            Some(ChatPresenceStatus::Typing(_) | ChatPresenceStatus::Recording(_))
                        ) {
                            self.presences.remove(&bare);
                        }
                    }
                }
            }
            WaEvent::PollUpdated {
                chat_jid,
                message_id,
                poll,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.poll = Some(poll);
                }
            }
            WaEvent::MessageStarred {
                chat_jid,
                message_id,
                starred,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.is_starred = starred;
                }
            }
            WaEvent::MessagePinned {
                chat_jid,
                message_id,
            } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.pinned_message_id = message_id.clone();
                }
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    for msg in list.iter_mut() {
                        msg.is_pinned = message_id.as_deref() == Some(msg.id.as_str());
                    }
                }
            }
            WaEvent::GroupInviteLinkLoaded { group_jid: _, link } => {
                let toast_task = self.show_toast("Link de convite copiado!".to_string());
                return Task::batch([iced::clipboard::write(link), toast_task]);
            }
            WaEvent::ChatActionFeedback(feedback) => {
                let safe = feedback.replace("@lid", "");
                return self.show_toast(safe);
            }
            WaEvent::CallsUpdated => {
                self.reload_calls();
            }
            WaEvent::StatusesUpdated => {
                self.reload_statuses();
                if self.status_viewer.is_some() {
                    return self.mark_current_status_viewed_and_fetch_media();
                }
                if self.rail_section == RailSection::Status {
                    return self.prefetch_unviewed_status_media();
                }
            }
            WaEvent::StatusMediaReady {
                status_id,
                local_path,
                thumb_path,
            } => {
                let mut decode_targets = Vec::new();
                for group in &mut self.status_groups {
                    for item in &mut group.items {
                        if item.id == status_id {
                            if let Some(ref lp) = local_path {
                                item.media_path = Some(lp.clone());
                                if item.kind == StatusMediaKind::Image {
                                    decode_targets.push((lp.clone(), MAX_INLINE_IMAGE_DECODE_SIDE));
                                }
                            }
                            if let Some(ref tp) = thumb_path {
                                item.thumb_path = Some(tp.clone());
                                decode_targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
                            }
                        }
                    }
                }
                if !decode_targets.is_empty() {
                    let task = self.queue_media_decodes(decode_targets);
                    self.sync_status_viewer_video();
                    return task;
                }
                self.sync_status_viewer_video();
            }
            WaEvent::ChannelsUpdated => {
                self.reload_channels();
            }
            WaEvent::ChannelPostsLoaded { channel_jid, posts } => {
                self.loading_channel_posts.remove(&channel_jid);
                self.channel_posts.insert(channel_jid.clone(), posts);
                let decode_targets = self.request_channel_media_if_needed(&channel_jid);
                if !decode_targets.is_empty() {
                    return self.queue_media_decodes(decode_targets);
                }
            }
            WaEvent::CommunitiesUpdated => {
                self.reload_communities();
            }
            WaEvent::CallLinkCreated(link) => {
                let safe_link = link.trim().to_string();
                self.last_call_link = Some(safe_link.clone());
                let toast_task =
                    self.show_toast("Link de ligação criado e copiado!".to_string());
                return Task::batch([iced::clipboard::write(safe_link), toast_task]);
            }
            WaEvent::IncomingCall {
                call_id,
                caller_name,
                peer_jid,
                is_video,
            } => {
                let safe_name = safe_display_name(&caller_name, &peer_jid);
                self.incoming_call = Some(IncomingCallBanner {
                    call_id,
                    caller_name: safe_name.clone(),
                    peer_jid,
                    is_video,
                });
                let kind = if is_video { "vídeo" } else { "voz" };
                return self.show_toast(format!("Ligação de {kind} recebida: {safe_name}"));
            }
            WaEvent::ChannelPostMediaReady {
                channel_jid,
                post_id,
                local_path,
            } => {
                let mut is_image = true;
                if let Some(posts) = self.channel_posts.get_mut(&channel_jid)
                    && let Some(post) = posts.iter_mut().find(|p| p.id == post_id)
                {
                    post.local_path = Some(local_path.clone());
                    is_image = !matches!(post.media_kind, Some(ChatMediaKind::Video));
                }
                if is_image && !local_path.is_empty() {
                    return self.queue_media_decodes(vec![(
                        local_path,
                        MAX_INLINE_IMAGE_DECODE_SIDE,
                    )]);
                }
            }
            WaEvent::ChannelPostUpdated { channel_jid, post } => {
                let lp_to_decode = post
                    .local_path
                    .clone()
                    .filter(|p| !p.is_empty() && matches!(post.media_kind, Some(ChatMediaKind::Image)));
                let posts = self.channel_posts.entry(channel_jid).or_default();
                if let Some(existing) = posts.iter_mut().find(|p| p.id == post.id) {
                    *existing = post;
                } else {
                    posts.push(post);
                    posts.sort_by_key(|p| p.timestamp);
                }
                if let Some(lp) = lp_to_decode {
                    return self.queue_media_decodes(vec![(lp, MAX_INLINE_IMAGE_DECODE_SIDE)]);
                }
            }
            WaEvent::ChatCleared(chat_jid) => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    list.clear();
                }
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.last_message.clear();
                    chat.last_sender_name = None;
                    chat.last_from_me = false;
                    chat.unread_count = 0;
                    chat.pinned_message_id = None;
                }
            }
            WaEvent::ChatDeleted(chat_jid) => {
                self.messages_by_chat.remove(&chat_jid);
                self.chats.retain(|c| c.jid != chat_jid);
                if self.selected_chat.as_deref() == Some(chat_jid.as_str()) {
                    self.selected_chat = None;
                    self.clear_chat_transient_ui();
                }
            }
            WaEvent::ContactBlocked { jid, blocked } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                    chat.is_blocked = blocked;
                }
            }
            WaEvent::Error(err) => {
                self.banner = Some((err, true));
            }
        }
        Task::none()
    }

    fn refresh_avatar_handles(&mut self) {
        self.avatar_handles.retain(|jid, _| {
            self.chats
                .iter()
                .any(|c| &c.jid == jid && c.avatar_path.is_some())
        });

        for chat in &self.chats {
            let Some(path) = &chat.avatar_path else {
                continue;
            };
            let needs_update = self
                .avatar_handles
                .get(&chat.jid)
                .map(|(cached_path, _)| cached_path != path)
                .unwrap_or(true);
            if needs_update {
                self.avatar_handles
                    .insert(chat.jid.clone(), (path.clone(), image::Handle::from_path(path)));
            }
        }

        if let Some(map) = self
            .storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .and_then(|s| s.load_contact_avatar_map().ok())
        {
            for (jid, path) in map {
                let needs_update = self
                    .sender_avatars
                    .get(&jid)
                    .map(|(cached_path, _)| cached_path != &path)
                    .unwrap_or(true);
                if needs_update {
                    self.sender_avatars
                        .insert(jid, (path.clone(), image::Handle::from_path(path)));
                }
            }
        }
    }

    fn load_messages_for(&mut self, jid: &str) {
        let loaded = self
            .storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .and_then(|store| store.load_messages(jid, MESSAGE_LOAD_LIMIT).ok());
        if let Some(msgs) = loaded {
            for msg in &msgs {
                if let Some(ref media) = msg.media {
                    self.cache_media_info_handles(media);
                }
            }
            self.messages_by_chat.insert(jid.to_string(), msgs);
        }
    }

    fn cache_media_info_handles(&mut self, _media: &MessageMediaInfo) {
        // Decodificação agora é feita assincronamente em RGBA (`queue_media_decodes`)
        // para garantir upload síncrono no iced_wgpu e evitar caixas pretas na abertura fria.
    }

    fn queue_media_decodes(&mut self, targets: Vec<(String, u32)>) -> Task<Message> {
        let mut batch = Vec::new();
        let mut seen = HashSet::new();
        for (path, max_side) in targets {
            if path.is_empty()
                || self.media_handles.contains_key(&path)
                || self.loading_media_handles.contains(&path)
                || self.failed_media_handles.contains(&path)
                || !seen.insert(path.clone())
            {
                continue;
            }
            self.loading_media_handles.insert(path.clone());
            batch.push((path, max_side));
            if batch.len() >= MAX_MEDIA_DECODE_BATCH {
                break;
            }
        }
        if batch.is_empty() {
            return Task::none();
        }
        // Divide em pequenos chunks paralelos para pintar pôsteres/figurinhas/miniaturas visíveis imediatamente.
        let mut tasks = Vec::new();
        for chunk in batch.chunks(MEDIA_DECODE_CHUNK_SIZE) {
            let chunk_vec = chunk.to_vec();
            let fallback_paths: Vec<String> = chunk_vec.iter().map(|(p, _)| p.clone()).collect();
            tasks.push(Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        chunk_vec
                            .into_iter()
                            .map(|(path, max_side)| {
                                let decoded = decode_media_to_rgba(&path, max_side);
                                (path, decoded)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
                    {
                        Ok(results) => results,
                        Err(err) => {
                            let msg = format!("spawn_blocking falhou: {err}");
                            fallback_paths
                                .into_iter()
                                .map(|p| (p, Err(msg.clone())))
                                .collect()
                        }
                    }
                },
                Message::MediaHandlesDecoded,
            ));
        }
        Task::batch(tasks)
    }

    fn queue_media_decodes_for_active_chat(&mut self) -> Task<Message> {
        let Some(jid) = self.selected_chat.as_deref() else {
            return Task::none();
        };
        let Some(msgs) = self.messages_by_chat.get(jid) else {
            return Task::none();
        };
        // Percorre das mais recentes para as mais antigas para priorizar o fundo visível do chat.
        let mut targets = Vec::new();
        for msg in msgs.iter().rev() {
            if !msg.is_deleted
                && let Some(ref media) = msg.media
            {
                collect_media_decode_targets(media, &mut targets);
                if targets.len() >= MAX_MEDIA_DECODE_BATCH * 2 {
                    break;
                }
            }
        }
        self.queue_media_decodes(targets)
    }

    fn queue_media_decodes_for_shared(&mut self, shared: &SharedItemsBundle) -> Task<Message> {
        let mut targets = Vec::new();
        for item in &shared.media {
            if let Some(ref tp) = item.thumb_path
                && !tp.is_empty()
            {
                targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
            }
            if matches!(item.kind, ChatMediaKind::Image | ChatMediaKind::Sticker)
                && let Some(ref lp) = item.local_path
                && !lp.is_empty()
            {
                targets.push((lp.clone(), MAX_THUMB_DECODE_SIDE));
            }
        }
        self.queue_media_decodes(targets)
    }

    fn prune_media_handles_for_active_chat(&mut self) {
        if self.animated_stickers.len() > MAX_CACHED_ANIMATED_STICKERS {
            let active = self.active_chat_sticker_paths();
            self.animated_stickers.retain(|k, _| active.contains(k));
        }
        if self.media_handles.len() <= MAX_MEDIA_HANDLES {
            return;
        }
        let mut keep = HashSet::new();
        if let Some(jid) = self.selected_chat.as_deref()
            && let Some(msgs) = self.messages_by_chat.get(jid)
        {
            for msg in msgs {
                if let Some(ref media) = msg.media {
                    if let Some(ref tp) = media.thumb_path {
                        keep.insert(tp.clone());
                    }
                    if let Some(ref lp) = media.local_path {
                        keep.insert(lp.clone());
                    }
                }
            }
        }
        match &self.right_panel {
            Some(RightPanel::ContactProfile { data, .. }) => {
                for item in &data.shared.media {
                    if let Some(ref tp) = item.thumb_path {
                        keep.insert(tp.clone());
                    }
                    if let Some(ref lp) = item.local_path {
                        keep.insert(lp.clone());
                    }
                }
            }
            Some(RightPanel::GroupInfo { data, .. }) => {
                for item in &data.shared.media {
                    if let Some(ref tp) = item.thumb_path {
                        keep.insert(tp.clone());
                    }
                    if let Some(ref lp) = item.local_path {
                        keep.insert(lp.clone());
                    }
                }
            }
            _ => {}
        }
        self.media_handles.retain(|k, _| keep.contains(k));
    }

    fn mark_message_downloading(&mut self, chat_jid: &str, message_id: &str) {
        if let Some(list) = self.messages_by_chat.get_mut(chat_jid)
            && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
            && let Some(media) = &mut msg.media
        {
            media.download_state = MediaDownloadState::Downloading;
        }
    }

    fn maybe_auto_download_active_chat(&mut self) {
        let Some(chat_jid) = self.selected_chat.clone() else {
            return;
        };
        let mut to_request = Vec::new();
        let mut visual_count = 0usize;
        let mut audio_count = 0usize;
        if let Some(msgs) = self.messages_by_chat.get(&chat_jid) {
            for m in msgs.iter().rev() {
                if m.is_deleted {
                    continue;
                }
                let Some(ref media) = m.media else {
                    continue;
                };
                if media.download_state != MediaDownloadState::NotDownloaded {
                    continue;
                }
                let key = format!("{chat_jid}\0{}", m.id);
                if self.auto_requested_media.contains(&key) {
                    continue;
                }
                match media.kind {
                    ChatMediaKind::Image | ChatMediaKind::Sticker
                        if visual_count < MAX_AUTO_DOWNLOAD_PER_SYNC =>
                    {
                        visual_count += 1;
                        to_request.push(m.id.clone());
                    }
                    ChatMediaKind::Audio if audio_count < MAX_AUTO_DOWNLOAD_AUDIO_PER_SYNC => {
                        audio_count += 1;
                        to_request.push(m.id.clone());
                    }
                    _ => {}
                }
                if visual_count >= MAX_AUTO_DOWNLOAD_PER_SYNC
                    && audio_count >= MAX_AUTO_DOWNLOAD_AUDIO_PER_SYNC
                {
                    break;
                }
            }
        }

        for message_id in to_request {
            let key = format!("{chat_jid}\0{message_id}");
            self.auto_requested_media.insert(key);
            let _ = self.cmd_tx.send(WaCommand::DownloadMedia {
                chat_jid: chat_jid.clone(),
                message_id,
            });
        }
    }

    fn active_chat_sticker_paths(&self) -> HashSet<String> {
        let Some(jid) = self.selected_chat.as_deref() else {
            return HashSet::new();
        };
        let Some(msgs) = self.messages_by_chat.get(jid) else {
            return HashSet::new();
        };
        select_active_animated_sticker_paths(msgs)
    }

    fn active_chat_has_animated_sticker(&self) -> bool {
        let active = self.active_chat_sticker_paths();
        active.iter().any(|p| {
            self.animated_stickers
                .get(p)
                .map(|s| s.frames.len() > 1)
                .unwrap_or(false)
        })
    }

    fn queue_animated_stickers_for_active_chat(&mut self) -> Task<Message> {
        let paths = self.active_chat_sticker_paths();
        if self.animated_stickers.len() > MAX_CACHED_ANIMATED_STICKERS {
            self.animated_stickers.retain(|k, _| paths.contains(k));
        }
        let mut tasks = Vec::new();
        for path in paths {
            if self.animated_stickers.contains_key(&path)
                || self.loading_animated_stickers.contains(&path)
                || self.failed_animated_stickers.contains(&path)
            {
                continue;
            }
            self.loading_animated_stickers.insert(path.clone());
            let path_clone = path.clone();
            tasks.push(Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        media::decode_animated_webp(
                            Path::new(&path_clone),
                            MAX_ANIMATED_STICKER_FRAMES,
                        )
                        .map_err(|e| e.to_string())
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
                },
                move |frames| Message::AnimatedStickerLoaded {
                    path: path.clone(),
                    frames,
                },
            ));
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    fn push_message(&mut self, msg: ChatMessage) {
        let entry = self
            .messages_by_chat
            .entry(msg.chat_jid.clone())
            .or_default();
        if !entry.iter().any(|existing| existing.id == msg.id) {
            entry.push(msg);
            entry.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)));
        }
    }

    fn sort_chats(&mut self) {
        self.chats.sort_by(|a, b| {
            b.is_pinned
                .cmp(&a.is_pinned)
                .then_with(|| b.last_timestamp.cmp(&a.last_timestamp))
                .then_with(|| a.name.cmp(&b.name))
        });
    }

    fn upsert_chat_in_memory(
        &mut self,
        jid: &str,
        name: Option<&str>,
        last_message: &str,
        last_sender_name: Option<&str>,
        last_from_me: bool,
        last_message_status: MessageReceiptStatus,
        timestamp: i64,
        increment_unread: bool,
        is_group: bool,
    ) {
        if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
            if let Some(new_name) = name.filter(|n| !n.trim().is_empty())
                && is_raw_identifier(&chat.name, &chat.jid)
            {
                chat.name = new_name.to_string();
            }
            if timestamp >= chat.last_timestamp {
                chat.last_timestamp = timestamp;
                chat.last_message = last_message.to_string();
                chat.last_from_me = last_from_me;
                chat.last_message_status = last_message_status;
                if let Some(s) = last_sender_name {
                    chat.last_sender_name = Some(s.to_string());
                }
            }
            if increment_unread {
                chat.unread_count += 1;
            }
            chat.is_group |= is_group;
        } else {
            let phone_number = jid.strip_suffix("@s.whatsapp.net").map(|s| s.to_string());
            self.chats.push(Chat {
                jid: jid.to_string(),
                name: name
                    .filter(|n| !n.trim().is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| display_name_from_jid(jid)),
                phone_number,
                avatar_path: None,
                last_message: last_message.to_string(),
                last_sender_name: last_sender_name.map(ToOwned::to_owned),
                last_from_me,
                last_message_status,
                last_timestamp: timestamp,
                unread_count: if increment_unread { 1 } else { 0 },
                is_group,
                is_pinned: false,
                is_muted: false,
                is_favorite: false,
                is_archived: false,
                pinned_message_id: None,
                has_unviewed_status: false,
                is_blocked: false,
            });
        }

        self.sort_chats();
    }

    pub fn view(&self) -> Element<'_, Message> {
        let base_body: Element<'_, Message> = if self.should_show_pairing_screen() {
            self.view_pairing()
        } else {
            self.view_main_layout()
        };

        let mut root_col = column![];
        if let Some((msg, is_err)) = &self.banner {
            let is_err = *is_err;
            let bar = container(
                row![
                    text(msg).size(13).color(self.palette().text_primary).width(Length::Fill),
                    button(icons::icon(icons::CLOSE, 16.0, self.palette().text_primary))
                        .on_press(Message::DismissBanner)
                        .style(icon_ghost_button_style)
                        .padding(4),
                ]
                .align_y(Alignment::Center)
                .spacing(12),
            )
            .width(Length::Fill)
            .padding([8, 16])
            .style(move |_| container::Style {
                background: Some(Background::Color(if is_err { BG_ERROR } else { BG_INFO })),
                ..Default::default()
            });
            root_col = root_col.push(bar);
        }
        root_col = root_col.push(base_body);

        let base = container(root_col)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(chat_canvas_style);

        let mut layers = Stack::new().width(Length::Fill).height(Length::Fill).push(base);

        // Backdrop para fechar menus suspensos ao clicar fora (inclui menu ⋮, menu + de anexos, picker e contexto)
        if self.sidebar_menu_open
            || self.chat_header_menu_open
            || self.attach_menu_open
            || self.chat_context_menu.is_some()
            || self.picker_open
            || self.open_message_menu.is_some()
        {
            layers = layers.push(
                mouse_area(
                    Space::new()
                        .width(Length::Fill)
                        .height(Length::Fill),
                )
                .on_press(Message::CloseOverlays),
            );
        }

        if self.sidebar_menu_open {
            layers = layers.push(self.view_sidebar_dropdown());
        }

        if self.chat_header_menu_open {
            layers = layers.push(self.view_chat_header_dropdown());
        }

        if self.attach_menu_open {
            layers = layers.push(self.view_attach_dropdown());
        }

        if let Some(ctx) = &self.chat_context_menu {
            layers = layers.push(self.view_chat_context_dropdown(ctx));
        }

        if self.picker_open {
            layers = layers.push(self.view_picker_tray());
        }

        if let Some(msg_id) = &self.open_message_menu {
            layers = layers.push(self.view_message_context_overlay(msg_id));
        }

        if let Some(modal) = &self.create_poll_modal {
            layers = layers.push(self.view_create_poll_modal(modal));
        }

        if let Some(ref group_jid) = self.confirm_leave_group_jid {
            layers = layers.push(self.view_leave_group_confirm_modal(group_jid));
        }

        if let Some(ref action) = self.chat_confirm_modal {
            layers = layers.push(self.view_chat_confirm_modal(action));
        }

        if let Some(ref toast) = self.toast_message {
            let seq = self.toast_seq;
            layers = layers.push(
                container(
                    container(
                        row![
                            text(toast).size(13).color(Color::WHITE),
                            button(icons::icon(icons::CLOSE, 14.0, Color::WHITE))
                                .on_press(Message::DismissToast(seq))
                                .padding(2)
                                .style(icon_ghost_button_style),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding([8, 14])
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(0.06, 0.14, 0.11, 0.94))),
                        border: Border {
                            color: WA_GREEN,
                            width: 1.0,
                            radius: 10.0.into(),
                        },
                        shadow: Shadow {
                            color: Color::from_rgba(0.0, 0.0, 0.0, 0.4),
                            offset: Vector::new(0.0, 4.0),
                            blur_radius: 12.0,
                        },
                        ..Default::default()
                    }),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(iced::Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 84.0,
                    left: 0.0,
                })
                .align_x(Alignment::Center)
                .align_y(Alignment::End),
            );
        }

        if let Some(modal) = &self.forward_modal {
            layers = layers.push(self.view_forward_modal(modal));
        }

        if let Some(modal) = &self.delete_modal {
            layers = layers.push(self.view_delete_modal(modal));
        }

        if let Some(preview) = &self.send_preview {
            layers = layers.push(self.view_send_preview_modal(preview));
        }

        if let Some(lightbox) = &self.media_lightbox {
            layers = layers.push(self.view_media_lightbox(lightbox));
        }

        if let Some(lightbox) = &self.photo_lightbox {
            layers = layers.push(self.view_photo_lightbox(lightbox));
        }

        if let Some(call) = &self.incoming_call {
            layers = layers.push(self.view_incoming_call_banner(call));
        }

        if let Some(modal) = &self.new_call_modal {
            layers = layers.push(self.view_new_call_modal(modal));
        }

        if let Some(modal) = &self.follow_channel_modal {
            layers = layers.push(self.view_follow_channel_modal(modal));
        }

        if let Some(modal) = &self.create_community_modal {
            layers = layers.push(self.view_create_community_modal(modal));
        }

        if let Some(comp) = &self.status_composer {
            layers = layers.push(self.view_status_composer_modal(comp));
        }

        if let Some(viewer) = &self.status_viewer {
            layers = layers.push(self.view_status_viewer(viewer));
        }

        if let Some(video) = &self.video_modal {
            layers = layers.push(self.view_video_modal(video));
        }

        if self.is_dragging_file && self.selected_chat.is_some() {
            layers = layers.push(self.view_drag_drop_overlay());
        }

        layers.into()
    }

    fn reload_calls(&mut self) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(calls) = store.load_call_logs(200)
        {
            self.call_logs = calls;
        }
        self.sync_extra_avatar_handles();
    }

    fn reload_statuses(&mut self) {
        let now_ts = Utc::now().timestamp();
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
            if let Ok(groups) = store.load_active_status_groups(now_ts) {
                self.status_groups = groups;
            }
            let unviewed_jids = store.get_unviewed_status_sender_jids(now_ts);
            if let Ok(chats) = store.load_chats() {
                self.chats = chats;
            } else {
                for chat in &mut self.chats {
                    chat.has_unviewed_status = !chat.is_group
                        && (unviewed_jids.contains(&chat.jid)
                            || unviewed_jids.contains(&strip_device_suffix(&chat.jid)));
                }
            }
        }
        if let Some((viewer_jid, viewer_idx)) = self
            .status_viewer
            .as_ref()
            .map(|v| (v.sender_jid.clone(), v.item_idx))
        {
            if let Some(group) = self
                .status_groups
                .iter()
                .find(|g| g.sender_jid == viewer_jid)
            {
                if group.items.is_empty() {
                    if let Some(mut old) = self.status_viewer.take() {
                        old.stop_video();
                    }
                } else if viewer_idx >= group.items.len() {
                    if let Some(mut old) = self.status_viewer.take() {
                        old.stop_video();
                    }
                    self.status_viewer =
                        Some(StatusViewerState::new(viewer_jid, group.items.len() - 1));
                }
            } else if let Some(mut old) = self.status_viewer.take() {
                old.stop_video();
            }
        }
        self.sync_extra_avatar_handles();
    }

    fn reload_channels(&mut self) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(channels) = store.load_channels()
        {
            self.channels = channels;
        }
        if let Some(sel) = self.selected_channel_jid.clone()
            && !self.channels.iter().any(|c| c.jid == sel)
        {
            self.selected_channel_jid = None;
        }
        self.sync_extra_avatar_handles();
    }

    fn load_channel_posts_from_db(&mut self, channel_jid: &str) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(posts) = store.load_channel_posts(channel_jid, 100)
        {
            self.channel_posts.insert(channel_jid.to_string(), posts);
        }
    }

    fn reload_communities(&mut self) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(communities) = store.load_communities()
        {
            self.communities = communities;
        }
        if let Some(sel) = self.selected_community_jid.clone()
            && !self.communities.iter().any(|c| c.jid == sel)
        {
            self.selected_community_jid = None;
        }
        self.sync_extra_avatar_handles();
    }

    fn sync_extra_avatar_handles(&mut self) {
        let mut wanted: Vec<(String, String)> = Vec::new();
        for c in &self.call_logs {
            if let Some(p) = &c.avatar_path {
                wanted.push((c.peer_jid.clone(), p.clone()));
            }
        }
        for g in &self.status_groups {
            if let Some(p) = &g.avatar_path {
                wanted.push((g.sender_jid.clone(), p.clone()));
            }
        }
        for ch in &self.channels {
            let resolved = ch.avatar_path.clone().or_else(|| {
                let fallback = crate::avatars::avatar_file_path(&ch.jid, "nl");
                fallback
                    .exists()
                    .then(|| fallback.to_string_lossy().to_string())
            });
            if let Some(p) = resolved {
                wanted.push((ch.jid.clone(), p));
            }
        }
        for cm in &self.communities {
            if let Some(p) = &cm.avatar_path {
                wanted.push((cm.jid.clone(), p.clone()));
            }
            for sg in &cm.subgroups {
                if let Some(p) = &sg.avatar_path {
                    wanted.push((sg.jid.clone(), p.clone()));
                }
            }
        }

        let wanted_jids: HashSet<&str> = wanted.iter().map(|(j, _)| j.as_str()).collect();
        self.extra_avatar_handles
            .retain(|jid, (path, _)| wanted_jids.contains(jid.as_str()) && Path::new(path).exists());

        for (jid, path) in wanted {
            let needs_insert = self
                .extra_avatar_handles
                .get(&jid)
                .map(|(old, _)| old != &path)
                .unwrap_or(true);
            if needs_insert && Path::new(&path).exists() {
                if let Ok((w, h, rgba)) =
                    decode_circular_avatar_to_rgba(&path, EXTRA_AVATAR_RGBA_SIZE)
                {
                    self.extra_avatar_handles
                        .insert(jid, (path, image::Handle::from_rgba(w, h, rgba)));
                } else {
                    self.extra_avatar_handles.remove(&jid);
                }
            }
        }
    }

    fn prefetch_unviewed_status_media(&mut self) -> Task<Message> {
        let mut decode_targets: Vec<(String, u32)> = Vec::new();
        for group in &self.status_groups {
            if group.is_me || group.unviewed_count == 0 {
                continue;
            }
            let Some(item) = group
                .items
                .iter()
                .find(|i| !i.from_me && i.viewed_at.is_none())
                .or_else(|| group.items.first())
            else {
                continue;
            };
            if !matches!(item.kind, StatusMediaKind::Image | StatusMediaKind::Video) {
                continue;
            }
            if let Some(ref lp) = item.media_path
                && !lp.is_empty()
                && Path::new(lp).exists()
                && item.kind == StatusMediaKind::Image
            {
                decode_targets.push((lp.clone(), MAX_INLINE_IMAGE_DECODE_SIDE));
            } else if let Some(ref tp) = item.thumb_path
                && !tp.is_empty()
                && Path::new(tp).exists()
            {
                decode_targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
            }
            let needs_download = item
                .media_path
                .as_deref()
                .map(|p| p.is_empty() || !Path::new(p).exists())
                .unwrap_or(true);
            if needs_download && self.auto_requested_status_media.insert(item.id.clone()) {
                let _ = self.cmd_tx.send(WaCommand::DownloadStatusMedia {
                    status_id: item.id.clone(),
                });
            }
        }
        if decode_targets.is_empty() {
            Task::none()
        } else {
            self.queue_media_decodes(decode_targets)
        }
    }

    fn mark_current_status_viewed_and_fetch_media(&mut self) -> Task<Message> {
        let Some((viewer_jid, viewer_idx)) = self
            .status_viewer
            .as_ref()
            .map(|v| (v.sender_jid.clone(), v.item_idx))
        else {
            return Task::none();
        };
        let mut status_to_mark: Option<(String, String)> = None;
        let mut status_to_download: Option<String> = None;
        let mut decode_targets: Vec<(String, u32)> = Vec::new();
        let now_ts = Utc::now().timestamp();
        let mut sender_had_all_viewed = false;

        if let Some(group) = self
            .status_groups
            .iter_mut()
            .find(|g| g.sender_jid == viewer_jid)
            && let Some(item) = group.items.get_mut(viewer_idx)
        {
            if !item.from_me && item.viewed_at.is_none() {
                item.viewed_at = Some(now_ts);
                status_to_mark = Some((item.id.clone(), item.sender_jid.clone()));
            }
            if let Some(ref lp) = item.media_path
                && Path::new(lp).exists()
                && item.kind == StatusMediaKind::Image
            {
                decode_targets.push((lp.clone(), MAX_INLINE_IMAGE_DECODE_SIDE));
            } else if let Some(ref tp) = item.thumb_path
                && Path::new(tp).exists()
            {
                decode_targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
            }
            if matches!(item.kind, StatusMediaKind::Image | StatusMediaKind::Video)
                && item
                    .media_path
                    .as_deref()
                    .map(|p| p.is_empty() || !Path::new(p).exists())
                    .unwrap_or(true)
            {
                status_to_download = Some(item.id.clone());
            }
            group.unviewed_count = group
                .items
                .iter()
                .filter(|i| !i.from_me && i.viewed_at.is_none())
                .count();
            sender_had_all_viewed = group.unviewed_count == 0 && !group.is_me;
        }

        if let Some((status_id, sender_jid)) = status_to_mark {
            if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                let _ = store.mark_status_viewed(&status_id, now_ts);
            }
            let _ = self.cmd_tx.send(WaCommand::MarkStatusViewed {
                status_id,
                sender_jid,
            });
        }
        if sender_had_all_viewed {
            let target_base = strip_device_suffix(&viewer_jid);
            for chat in &mut self.chats {
                if !chat.is_group
                    && (chat.jid == viewer_jid || strip_device_suffix(&chat.jid) == target_base)
                {
                    chat.has_unviewed_status = false;
                }
            }
        }
        if let Some(status_id) = status_to_download {
            let _ = self
                .cmd_tx
                .send(WaCommand::DownloadStatusMedia { status_id });
        }
        if !decode_targets.is_empty() {
            return self.queue_media_decodes(decode_targets);
        }
        Task::none()
    }

    fn should_show_pairing_screen(&self) -> bool {
        matches!(self.status, ConnectionStatus::AwaitingQr)
            || (matches!(self.status, ConnectionStatus::LoggedOut) && self.chats.is_empty())
            || (matches!(self.status, ConnectionStatus::Connecting) && self.chats.is_empty())
    }

    fn view_pairing(&self) -> Element<'_, Message> {
        let header = column![
            text("WhatsApp Rustlevin").size(26).color(self.palette().text_primary),
            text("Cliente desktop nativo em Rust").size(13).color(self.palette().text_muted),
        ]
        .spacing(4)
        .align_x(Alignment::Center);

        let qr_content: Element<'_, Message> = if let Some(data) = &self.qr_data {
            container(qr_code(data).cell_size(5.0).style(qr_style))
                .padding(16)
                .style(white_card_style)
                .into()
        } else if matches!(self.status, ConnectionStatus::LoggedOut) {
            column![
                text("Sessão encerrada.").size(15).color(self.palette().text_primary),
                button(text("Gerar novo QR Code").size(13).color(Color::BLACK))
                    .on_press(Message::Reconnect)
                    .padding([10, 20])
                    .style(accent_pill_button_style),
            ]
            .spacing(16)
            .align_x(Alignment::Center)
            .into()
        } else {
            container(
                text("Aguardando QR Code do WhatsApp...")
                    .size(14)
                    .color(self.palette().text_muted),
            )
            .padding(48)
            .into()
        };

        let instructions = column![
            text("Como conectar:").size(13).color(ACCENT_BRIGHT),
            text("1. Abra o WhatsApp no seu celular")
                .size(13)
                .color(self.palette().text_primary),
            text("2. Vá em Aparelhos conectados → Conectar aparelho")
                .size(13)
                .color(self.palette().text_primary),
            text("3. Aponte a câmera para o QR Code acima")
                .size(13)
                .color(self.palette().text_primary),
        ]
        .spacing(6)
        .align_x(Alignment::Start);

        let card = container(
            column![header, qr_content, instructions]
                .spacing(22)
                .align_x(Alignment::Center),
        )
        .padding(36)
        .style(modal_card_style);

        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(chat_canvas_style)
            .into()
    }

    fn view_main_layout(&self) -> Element<'_, Message> {
        let mut layout = row![self.view_rail(), v_divider()];

        match self.rail_section {
            RailSection::Chats | RailSection::Archived => {
                layout = layout
                    .push(self.view_sidebar())
                    .push(v_divider())
                    .push(self.view_chat_panel());
                if let Some(panel) = &self.right_panel {
                    layout = layout
                        .push(v_divider())
                        .push(self.view_right_panel(panel));
                }
            }
            RailSection::Calls => {
                layout = layout
                    .push(self.view_calls_sidebar())
                    .push(v_divider())
                    .push(self.view_calls_main_panel());
            }
            RailSection::Status => {
                layout = layout
                    .push(self.view_status_sidebar())
                    .push(v_divider())
                    .push(self.view_status_main_panel());
            }
            RailSection::Channels => {
                layout = layout
                    .push(self.view_channels_sidebar())
                    .push(v_divider())
                    .push(self.view_channels_main_panel());
            }
            RailSection::Communities => {
                layout = layout
                    .push(self.view_communities_sidebar())
                    .push(v_divider())
                    .push(self.view_communities_main_panel());
            }
            RailSection::Settings => {
                layout = layout
                    .push(self.view_settings_sidebar())
                    .push(v_divider())
                    .push(self.view_settings_main_panel());
            }
        }

        layout.width(Length::Fill).height(Length::Fill).into()
    }

    fn rail_icon_button<'a>(
        &'a self,
        icon_bytes: &'static [u8],
        size: f32,
        active: bool,
        msg: Message,
        badge_count: Option<usize>,
        green_dot: bool,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let icon_color = if active {
            ACCENT_BRIGHT
        } else {
            pal.text_muted
        };
        let base_icon = container(icons::icon(icon_bytes, size, icon_color))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        let inner: Element<'a, Message> = if let Some(count) = badge_count.filter(|&c| c > 0) {
            let badge_text = if count > 99 {
                "99+".to_string()
            } else {
                count.to_string()
            };
            Stack::new()
                .width(Length::Fixed(40.0))
                .height(Length::Fixed(40.0))
                .push(base_icon)
                .push(
                    container(
                        container(text(badge_text).size(9.5).color(Color::BLACK))
                            .height(Length::Fixed(16.0))
                            .padding([0, 4])
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .style(rail_badge_style),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(iced::Padding {
                        top: 2.0,
                        right: 1.0,
                        bottom: 0.0,
                        left: 0.0,
                    })
                    .align_x(Alignment::End)
                    .align_y(Alignment::Start),
                )
                .into()
        } else if green_dot {
            let bg_rail = pal.bg_rail;
            Stack::new()
                .width(Length::Fixed(40.0))
                .height(Length::Fixed(40.0))
                .push(base_icon)
                .push(
                    container(
                        container(Space::new().width(8.5).height(8.5)).style(move |_| {
                            container::Style {
                                background: Some(Background::Color(ACCENT_BRIGHT)),
                                border: Border {
                                    color: bg_rail,
                                    width: 1.5,
                                    radius: 5.0.into(),
                                },
                                ..Default::default()
                            }
                        }),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(iced::Padding {
                        top: 6.0,
                        right: 6.0,
                        bottom: 0.0,
                        left: 0.0,
                    })
                    .align_x(Alignment::End)
                    .align_y(Alignment::Start),
                )
                .into()
        } else {
            base_icon.into()
        };

        button(inner)
            .on_press(msg)
            .width(Length::Fixed(40.0))
            .height(Length::Fixed(40.0))
            .padding(0)
            .style(move |theme, status| rail_button_style(theme, active, status))
            .into()
    }

    fn view_own_avatar_circle(&self, size: f32) -> Element<'_, Message> {
        let my_group = self.status_groups.iter().find(|g| g.is_me);
        if let Some(me) = my_group {
            return self.view_extra_avatar(&me.sender_jid, "Eu", false, size);
        }
        container(icons::icon(icons::USER_CARD, size * 0.55, Color::WHITE))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| avatar_circle_style(WA_GREEN, size / 2.0))
            .into()
    }

    fn view_rail(&self) -> Element<'_, Message> {
        let unread_chats_count = self
            .chats
            .iter()
            .filter(|c| !c.is_archived && c.unread_count > 0)
            .count();
        let archived_count = self.chats.iter().filter(|c| c.is_archived).count();
        let has_unviewed_status = self
            .status_groups
            .iter()
            .any(|g| !g.is_me && g.unviewed_count > 0)
            || self.chats.iter().any(|c| !c.is_group && c.has_unviewed_status);
        let status_dot_color = match &self.status {
            ConnectionStatus::Connected => ACCENT,
            ConnectionStatus::Connecting | ConnectionStatus::AwaitingQr => STATUS_WARN,
            ConnectionStatus::Disconnected(_) | ConnectionStatus::LoggedOut => DANGER,
        };
        let pal = self.palette();

        let chats_btn = self.rail_icon_button(
            icons::CHATS,
            20.0,
            self.rail_section == RailSection::Chats,
            Message::SelectRailSection(RailSection::Chats),
            if unread_chats_count > 0 {
                Some(unread_chats_count)
            } else {
                None
            },
            false,
        );
        let calls_btn = self.rail_icon_button(
            icons::PHONE,
            20.0,
            self.rail_section == RailSection::Calls,
            Message::SelectRailSection(RailSection::Calls),
            None,
            false,
        );
        let status_btn = self.rail_icon_button(
            icons::STATUS_RING,
            21.0,
            self.rail_section == RailSection::Status,
            Message::SelectRailSection(RailSection::Status),
            None,
            has_unviewed_status,
        );
        let channels_btn = self.rail_icon_button(
            icons::CHANNELS,
            21.0,
            self.rail_section == RailSection::Channels,
            Message::SelectRailSection(RailSection::Channels),
            None,
            false,
        );
        let communities_btn = self.rail_icon_button(
            icons::COMMUNITIES,
            22.0,
            self.rail_section == RailSection::Communities,
            Message::SelectRailSection(RailSection::Communities),
            None,
            false,
        );

        let mut col = column![
            chats_btn,
            calls_btn,
            status_btn,
            channels_btn,
            communities_btn,
        ]
        .spacing(8)
        .align_x(Alignment::Center)
        .push(Space::new().height(Length::Fill));

        // Indicador discreto de conexão
        col = col.push(
            container(Space::new().width(8.0).height(8.0)).style(move |_| container::Style {
                background: Some(Background::Color(status_dot_color)),
                border: Border {
                    radius: 4.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );

        if matches!(
            self.status,
            ConnectionStatus::Disconnected(_) | ConnectionStatus::LoggedOut
        ) {
            col = col.push(
                button(
                    container(icons::icon(icons::REFRESH, 18.0, pal.text_muted))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::Reconnect)
                .width(Length::Fixed(38.0))
                .height(Length::Fixed(38.0))
                .padding(0)
                .style(icon_ghost_button_style),
            );
        }

        let archived_btn = self.rail_icon_button(
            icons::ARCHIVE,
            19.0,
            self.rail_section == RailSection::Archived,
            Message::SelectRailSection(RailSection::Archived),
            if archived_count > 0 {
                Some(archived_count)
            } else {
                None
            },
            false,
        );
        let settings_btn = self.rail_icon_button(
            icons::SETTINGS,
            19.0,
            self.rail_section == RailSection::Settings,
            Message::SelectRailSection(RailSection::Settings),
            None,
            false,
        );
        let own_avatar = button(self.view_own_avatar_circle(30.0))
            .on_press(Message::OpenMyProfile)
            .padding(2)
            .style(icon_ghost_button_style);

        col = col
            .push(archived_btn)
            .push(settings_btn)
            .push(own_avatar);

        container(col)
            .width(Length::Fixed(56.0))
            .height(Length::Fill)
            .padding([12, 0])
            .align_x(Alignment::Center)
            .style(rail_style)
            .into()
    }

    fn view_sidebar(&self) -> Element<'_, Message> {
        let now_date = Local::now().date_naive();

        let is_archived_tab =
            self.rail_section == RailSection::Archived || self.filter == ChatFilter::Archived;
        let header_title = if is_archived_tab {
            "Arquivadas"
        } else {
            "Conversas"
        };
        let header = container(
            row![
                text(header_title).size(20).color(self.palette().text_primary),
                Space::new().width(Length::Fill),
                button(
                    container(icons::icon(icons::MORE_VERT, 20.0, self.palette().text_muted))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::ToggleSidebarMenu)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(icon_ghost_button_style),
                button(
                    container(icons::icon(icons::NEW_CHAT, 20.0, Color::BLACK))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::ToggleNewChat)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(|_, status| accent_circle_button_style(17.0, status)),
            ]
            .align_y(Alignment::Center)
            .spacing(8),
        )
        .width(Length::Fill)
        .padding([12, 16]);

        let mut sidebar_col = column![header];

        if self.show_new_chat {
            let new_chat_box = container(
                row![
                    text_input("Número com DDI e DDD (ex: 55119...)", &self.new_chat_phone)
                        .on_input(Message::NewChatPhoneChanged)
                        .on_submit(Message::SubmitNewChat)
                        .padding([8, 12])
                        .size(13)
                        .style(pill_input_style)
                        .width(Length::Fill),
                    button(text("Abrir").size(12).color(Color::BLACK))
                        .on_press(Message::SubmitNewChat)
                        .padding([8, 14])
                        .style(accent_pill_button_style),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([0, 14]);
            sidebar_col = sidebar_col.push(new_chat_box).push(Space::new().height(8.0));
        }

        // Busca em formato pílula
        let search_pill = container(
            row![
                icons::icon(icons::SEARCH, 16.0, self.palette().text_muted),
                text_input("Pesquisar ou começar uma nova conversa", &self.search)
                    .id(sidebar_search_id())
                    .on_input(Message::SearchChanged)
                    .padding([6, 4])
                    .size(13)
                    .style(borderless_input_style)
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([2, 12])
        .width(Length::Fill)
        .style(search_pill_style);

        sidebar_col = sidebar_col.push(container(search_pill).padding([0, 12]));

        // Chips de filtro: Tudo | Não lidas | Favoritas | Grupos (apenas em Conversas)
        if !is_archived_tab {
            let unread_chats_count = self
                .chats
                .iter()
                .filter(|c| !c.is_archived && c.unread_count > 0)
                .count();
            let groups_count = self
                .chats
                .iter()
                .filter(|c| !c.is_archived && c.is_group)
                .count();

            let unread_label = if unread_chats_count > 0 {
                format!("Não lidas {unread_chats_count}")
            } else {
                "Não lidas".to_string()
            };
            let groups_label = if groups_count > 0 {
                format!("Grupos {groups_count}")
            } else {
                "Grupos".to_string()
            };

            let chips = row![
                self.view_filter_chip("Tudo", ChatFilter::All),
                self.view_filter_chip(unread_label, ChatFilter::Unread),
                self.view_filter_chip("Favoritas", ChatFilter::Favorites),
                self.view_filter_chip(groups_label, ChatFilter::Groups),
            ]
            .spacing(6);

            sidebar_col = sidebar_col.push(container(chips).padding([10, 12]));
        } else {
            sidebar_col = sidebar_col.push(Space::new().height(8.0));
        }

        let needle = self.search.trim().to_lowercase();
        let mut chat_list = column![]
            .spacing(2)
            .padding(iced::Padding {
                top: 2.0,
                right: 10.0,
                bottom: 6.0,
                left: 8.0,
            })
            .width(Length::Fill);
        let mut visible_count = 0;

        let archived_count = self.chats.iter().filter(|c| c.is_archived).count();
        let pal = self.palette();

        if self.filter == ChatFilter::Archived {
            let back_row = button(
                row![
                    icons::icon(icons::BACK, 16.0, pal.text_primary),
                    text(format!("Voltar ({archived_count} arquivadas)"))
                        .size(13)
                        .color(pal.text_primary),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .on_press(Message::SetFilter(ChatFilter::All))
            .padding([8, 12])
            .width(Length::Fill)
            .style(menu_item_style);
            chat_list = chat_list.push(back_row);
        } else if archived_count > 0 {
            let archived_row = button(
                row![
                    icons::icon(icons::ARCHIVE, 16.0, WA_GREEN),
                    text("Arquivadas")
                        .size(13.5)
                        .color(pal.text_primary)
                        .width(Length::Fill),
                    text(archived_count.to_string()).size(12).color(WA_GREEN),
                ]
                .spacing(12)
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .on_press(Message::SetFilter(ChatFilter::Archived))
            .padding([8, 12])
            .width(Length::Fill)
            .style(menu_item_style);
            chat_list = chat_list.push(archived_row);
        }

        for chat in &self.chats {
            if chat.jid == "status@broadcast" || chat.jid.ends_with("@newsletter") {
                continue;
            }
            match self.filter {
                ChatFilter::All if chat.is_archived => continue,
                ChatFilter::Unread if chat.unread_count == 0 || chat.is_archived => continue,
                ChatFilter::Favorites if !chat.is_favorite || chat.is_archived => continue,
                ChatFilter::Groups if !chat.is_group || chat.is_archived => continue,
                ChatFilter::Archived if !chat.is_archived => continue,
                _ => {}
            }

            if !needle.is_empty()
                && !chat.name.to_lowercase().contains(&needle)
                && !chat.jid.to_lowercase().contains(&needle)
                && !chat
                    .phone_number
                    .as_deref()
                    .map(|p| p.to_lowercase().contains(&needle))
                    .unwrap_or(false)
                && !chat.last_message.to_lowercase().contains(&needle)
            {
                continue;
            }
            visible_count += 1;

            let is_selected = self.selected_chat.as_deref() == Some(chat.jid.as_str());
            let time_str = format_chat_list_time(chat.last_timestamp, now_date);
            let active_chat_state = self.active_activity_label(&chat.jid, chat.is_group, true);
            let show_dm_check = active_chat_state.is_none()
                && !chat.is_group
                && chat.last_from_me
                && !chat.last_message.is_empty();
            let clean_last_message = collapse_preview_whitespace(&chat.last_message);
            let (media_badge, badge_text) = split_preview_media_prefix(&clean_last_message);
            let group_sender_prefix = if chat.is_group {
                sanitize_group_sender_prefix(chat.last_sender_name.as_deref())
            } else {
                None
            };

            let mut top_row = row![
                container(
                    text(truncate_chars(&collapse_preview_whitespace(&chat.name), 26))
                        .size(14.5)
                        .color(self.palette().text_primary)
                        .wrapping(text::Wrapping::None)
                )
                .width(Length::Fill)
                .clip(true),
            ]
            .align_y(Alignment::Center)
            .spacing(8);

            if !time_str.is_empty() {
                top_row = top_row.push(
                    text(time_str)
                        .size(11.5)
                        .wrapping(text::Wrapping::None)
                        .color(if chat.unread_count > 0 {
                            ACCENT_BRIGHT
                        } else {
                            self.palette().text_muted
                        }),
                );
            }

            let mut bottom_row = row![].align_y(Alignment::Center).spacing(4);
            if show_dm_check {
                bottom_row =
                    bottom_row.push(receipt_tick_icon(chat.last_message_status, 14.0, pal.text_muted));
            }
            if let Some(activity_text) = active_chat_state {
                bottom_row = bottom_row.push(
                    container(
                        text(activity_text)
                            .size(12.5)
                            .color(ACCENT_BRIGHT)
                            .wrapping(text::Wrapping::None)
                    )
                    .width(Length::Fill)
                    .clip(true),
                );
            } else if let Some(badge) = media_badge {
                let mut preview_row = row![].spacing(4).align_y(Alignment::Center);
                if let Some(sender) = group_sender_prefix {
                    preview_row = preview_row.push(
                        text(format!("{}:", truncate_chars(&sender, 12)))
                            .size(12.5)
                            .color(pal.text_muted)
                            .wrapping(text::Wrapping::None),
                    );
                }
                preview_row = preview_row.push(icons::icon(
                    preview_badge_icon(badge),
                    13.0,
                    pal.text_muted,
                ));
                let display_label = if badge_text.trim().is_empty() {
                    preview_badge_label(badge).to_string()
                } else {
                    truncate_chars(&badge_text, 28)
                };
                preview_row = preview_row.push(
                    text(display_label)
                        .size(12.5)
                        .color(pal.text_muted)
                        .wrapping(text::Wrapping::None),
                );
                bottom_row = bottom_row.push(
                    container(preview_row)
                        .width(Length::Fill)
                        .clip(true),
                );
            } else {
                let preview = if clean_last_message.is_empty() {
                    "Sem mensagens ainda".to_string()
                } else if let Some(sender) = group_sender_prefix {
                    truncate_chars(&format!("{sender}: {clean_last_message}"), 33)
                } else {
                    truncate_chars(&clean_last_message, 32)
                };
                bottom_row = bottom_row.push(
                    container(
                        text(preview)
                            .size(12.5)
                            .color(pal.text_muted)
                            .wrapping(text::Wrapping::None)
                    )
                    .width(Length::Fill)
                    .clip(true),
                );
            }

            if chat.is_muted {
                bottom_row = bottom_row.push(icons::icon(icons::MUTE, 14.0, pal.text_subtle));
            }
            if chat.is_pinned {
                bottom_row = bottom_row.push(icons::icon(icons::PIN, 14.0, pal.text_subtle));
            }
            if chat.unread_count > 0 {
                let badge = container(
                    text(chat.unread_count.to_string())
                        .size(11)
                        .color(Color::BLACK),
                )
                .height(Length::Fixed(20.0))
                .padding([0, 6])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(unread_badge_style);
                bottom_row = bottom_row.push(badge);
            }

            let ring_state = if !chat.is_group && chat.has_unviewed_status {
                StatusRingState::Unviewed
            } else {
                StatusRingState::None
            };
            let avatar_size = if ring_state == StatusRingState::None {
                46.0
            } else {
                40.0
            };
            let base_avatar =
                self.view_avatar(&chat.jid, &chat.name, chat.is_group, avatar_size, false);
            let avatar = view_avatar_with_status_ring(
                base_avatar,
                avatar_size,
                ring_state,
                if is_selected {
                    pal.bg_chat_active
                } else {
                    pal.bg_sidebar
                },
            );
            let text_col = column![top_row, bottom_row].spacing(3).width(Length::Fill);
            let item_content = row![avatar, text_col]
                .spacing(12)
                .align_y(Alignment::Center)
                .width(Length::Fill);

            let btn = button(item_content)
                .on_press(Message::SelectChat(chat.jid.clone()))
                .padding([8, 10])
                .width(Length::Fill)
                .style(move |theme, status| chat_item_style(theme, is_selected, status));

            let row_with_ctx = mouse_area(btn)
                .on_right_press(Message::OpenChatContextMenu(chat.jid.clone()));

            chat_list = chat_list.push(row_with_ctx);
        }

        if visible_count == 0 {
            let empty_msg = match self.filter {
                ChatFilter::Unread => "Nenhuma conversa não lida.",
                ChatFilter::Favorites => "Nenhuma conversa favorita sincronizada.",
                ChatFilter::Groups => "Nenhum grupo encontrado.",
                ChatFilter::Archived => "Nenhuma conversa arquivada.",
                ChatFilter::All if self.chats.is_empty() => {
                    "Nenhuma conversa ainda.\nClique em '+' para começar."
                }
                ChatFilter::All => "Nenhuma conversa encontrada.",
            };
            chat_list = chat_list.push(
                container(text(empty_msg).size(13).color(self.palette().text_muted))
                    .padding(24)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            );
        }

        sidebar_col = sidebar_col.push(
            scrollable(chat_list)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .height(Length::Fill)
                .width(Length::Fill),
        );

        container(sidebar_col)
            .width(Length::Fixed(360.0))
            .height(Length::Fill)
            .style(sidebar_style)
            .into()
    }

    fn view_filter_chip(
        &self,
        label: impl Into<String>,
        target: ChatFilter,
    ) -> Element<'_, Message> {
        let active = self.filter == target;
        button(text(label.into()).size(12).color(if active {
            ACCENT_BRIGHT
        } else {
            self.palette().text_muted
        }))
        .on_press(Message::SetFilter(target))
        .padding([5, 11])
        .style(move |theme, status| chip_style(theme, active, status))
        .into()
    }

    fn view_avatar(
        &self,
        jid: &str,
        name: &str,
        is_group: bool,
        size: f32,
        prefer_sender_cache: bool,
    ) -> Element<'_, Message> {
        let handle_opt = if prefer_sender_cache {
            self.sender_avatars
                .get(jid)
                .or_else(|| self.avatar_handles.get(jid))
        } else {
            self.avatar_handles
                .get(jid)
                .or_else(|| self.sender_avatars.get(jid))
        };

        if let Some((_, handle)) = handle_opt {
            return image(handle.clone())
                .width(Length::Fixed(size))
                .height(Length::Fixed(size))
                .content_fit(ContentFit::Cover)
                .into();
        }

        let initials = avatar_initials(name, is_group);
        let bg = avatar_fallback_color(jid);
        let font_size = (size * 0.36).round();

        container(text(initials).size(font_size).color(TEXT_PRIMARY))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| avatar_circle_style(bg, size / 2.0))
            .into()
    }

    fn view_extra_avatar(
        &self,
        jid: &str,
        name: &str,
        is_group: bool,
        size: f32,
    ) -> Element<'_, Message> {
        let pal = self.palette();
        let handle_opt = self
            .extra_avatar_handles
            .get(jid)
            .or_else(|| self.avatar_handles.get(jid))
            .or_else(|| self.sender_avatars.get(jid));
        if let Some((_, handle)) = handle_opt {
            return container(
                image(handle.clone())
                    .width(Length::Fixed(size))
                    .height(Length::Fixed(size))
                    .content_fit(ContentFit::Cover),
            )
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .clip(true)
            .into();
        }
        let initials = avatar_initials(name, is_group);
        let base_bg = avatar_fallback_color(jid);
        let bg = if pal.is_light {
            Color::from_rgb(
                base_bg.r * 0.35 + 0.65,
                base_bg.g * 0.35 + 0.65,
                base_bg.b * 0.35 + 0.65,
            )
        } else {
            base_bg
        };
        let font_size = (size * 0.36).round();
        container(text(initials).size(font_size).color(pal.text_primary))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| avatar_circle_style(bg, size / 2.0))
            .into()
    }

    // ---- Ligações Tab ----

    fn view_calls_sidebar(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let now_date = Local::now().date_naive();

        let header = container(
            row![
                text("Ligações").size(20).color(pal.text_primary),
                Space::new().width(Length::Fill),
                button(
                    container(icons::icon(icons::PHONE, 17.0, Color::BLACK))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::OpenNewCallModal { is_video: false })
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(|_, status| accent_circle_button_style(17.0, status)),
            ]
            .align_y(Alignment::Center)
            .spacing(8),
        )
        .width(Length::Fill)
        .padding([12, 16]);

        let search_pill = container(
            row![
                icons::icon(icons::SEARCH, 16.0, pal.text_muted),
                text_input("Pesquisar ligações", &self.calls_search)
                    .on_input(Message::CallsSearchChanged)
                    .padding([6, 4])
                    .size(13)
                    .style(borderless_input_style)
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([2, 12])
        .width(Length::Fill)
        .style(search_pill_style);

        let needle = self.calls_search.trim().to_lowercase();
        let mut list = column![]
            .spacing(4)
            .padding(iced::Padding {
                top: 8.0,
                right: 10.0,
                bottom: 10.0,
                left: 8.0,
            })
            .width(Length::Fill);

        // Favoritos
        list = list.push(
            container(text("Favoritos").size(12.5).color(pal.text_muted)).padding([4, 8]),
        );
        let favorites: Vec<&Chat> = self
            .chats
            .iter()
            .filter(|c| !c.is_group && c.is_favorite && !c.is_archived)
            .take(5)
            .collect();
        if favorites.is_empty() {
            list = list.push(
                button(
                    row![
                        container(icons::icon(icons::PLUS_CIRCLE, 20.0, ACCENT_BRIGHT))
                            .width(Length::Fixed(40.0))
                            .height(Length::Fixed(40.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .style(move |_| avatar_circle_style(pal.bg_chip_active, 20.0)),
                        text("Adicionar favorito").size(14).color(pal.text_primary),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::OpenNewCallModal { is_video: false })
                .padding([8, 10])
                .width(Length::Fill)
                .style(menu_item_style),
            );
        } else {
            for fav in favorites {
                let name = safe_display_name(&fav.name, &fav.jid);
                list = list.push(
                    container(
                        row![
                            self.view_avatar(&fav.jid, &name, false, 38.0, false),
                            text(truncate_chars(&name, 22))
                                .size(14)
                                .color(pal.text_primary)
                                .width(Length::Fill)
                                .wrapping(text::Wrapping::None),
                            button(icons::icon(icons::PHONE, 16.0, ACCENT_BRIGHT))
                                .on_press(Message::StartCallWith {
                                    peer_jid: fav.jid.clone(),
                                    is_video: false,
                                })
                                .padding(6)
                                .style(icon_ghost_button_style),
                            button(icons::icon(icons::VIDEO_CALL, 17.0, ACCENT_BRIGHT))
                                .on_press(Message::StartCallWith {
                                    peer_jid: fav.jid.clone(),
                                    is_video: true,
                                })
                                .padding(6)
                                .style(icon_ghost_button_style),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([6, 10])
                    .width(Length::Fill),
                );
            }
        }

        // Recentes
        list = list.push(Space::new().height(6.0)).push(
            container(text("Recentes").size(12.5).color(pal.text_muted)).padding([4, 8]),
        );
        let mut recent_count = 0usize;
        for call in &self.call_logs {
            let display = safe_display_name(&call.display_name, &call.peer_jid);
            if !needle.is_empty()
                && !display.to_lowercase().contains(&needle)
                && !call.peer_jid.to_lowercase().contains(&needle)
            {
                continue;
            }
            recent_count += 1;
            let is_selected = self.selected_call_id.as_deref() == Some(call.call_id.as_str());
            let is_missed = matches!(
                call.outcome,
                CallOutcome::Missed | CallOutcome::Rejected | CallOutcome::Unavailable
            ) && !call.from_me;
            let (dir_icon, dir_color, base_label) = if call.from_me {
                (icons::PHONE_OUT, ACCENT_BRIGHT, "Ligação efetuada")
            } else if is_missed {
                (icons::PHONE_MISSED, DANGER, "Ligação perdida")
            } else {
                (icons::PHONE_IN, ACCENT_BRIGHT, "Ligação recebida")
            };
            let subtitle = if call.group_count > 1 {
                format!("{base_label} ({})", call.group_count)
            } else {
                base_label.to_string()
            };
            let date_str = format_chat_list_time(call.start_time, now_date);
            let avatar = self.view_extra_avatar(&call.peer_jid, &display, call.is_group, 42.0);
            let title_color = if is_missed { DANGER } else { pal.text_primary };
            let call_row = row![
                avatar,
                column![
                    row![
                        text(truncate_chars(&display, 22))
                            .size(14.5)
                            .color(title_color)
                            .width(Length::Fill)
                            .wrapping(text::Wrapping::None),
                        text(date_str)
                            .size(11.5)
                            .color(pal.text_muted)
                            .wrapping(text::Wrapping::None),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    row![
                        icons::icon(dir_icon, 13.0, dir_color),
                        text(subtitle)
                            .size(12.5)
                            .color(if is_missed { DANGER } else { pal.text_muted })
                            .wrapping(text::Wrapping::None),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                ]
                .spacing(2)
                .width(Length::Fill),
                icons::icon(
                    if call.is_video {
                        icons::VIDEO_CALL
                    } else {
                        icons::PHONE
                    },
                    16.0,
                    pal.text_muted,
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .width(Length::Fill);

            list = list.push(
                button(call_row)
                    .on_press(Message::SelectCallEntry(call.call_id.clone()))
                    .padding([8, 10])
                    .width(Length::Fill)
                    .style(move |theme, status| chat_item_style(theme, is_selected, status)),
            );
        }

        if recent_count == 0 {
            list = list.push(
                container(
                    text("Nenhuma ligação recente registrada.")
                        .size(13)
                        .color(pal.text_muted),
                )
                .padding(20)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }

        container(
            column![
                header,
                container(search_pill).padding([0, 12]),
                scrollable(list)
                    .direction(thin_scrollbar_direction())
                    .style(thin_scrollable_style)
                    .height(Length::Fill)
                    .width(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fixed(360.0))
        .height(Length::Fill)
        .style(sidebar_style)
        .into()
    }

    fn view_calls_main_panel(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let now_date = Local::now().date_naive();

        let body: Element<'_, Message> = if let Some(call_id) = &self.selected_call_id
            && let Some(call) = self.call_logs.iter().find(|c| &c.call_id == call_id)
        {
            let display = safe_display_name(&call.display_name, &call.peer_jid);
            let outcome_label = match (call.from_me, call.outcome) {
                (true, CallOutcome::Connected) => "Ligação efetuada",
                (true, CallOutcome::Cancelled) => "Ligação cancelada",
                (true, CallOutcome::Unavailable) => "Não atendida",
                (true, _) => "Ligação efetuada",
                (false, CallOutcome::Connected) => "Ligação recebida",
                (false, CallOutcome::Missed) => "Ligação perdida",
                (false, CallOutcome::Rejected) => "Ligação recusada",
                (false, _) => "Ligação recebida",
            };
            let duration_str = if call.duration_secs > 0 {
                format!(" • {}", format_media_duration(call.duration_secs))
            } else {
                String::new()
            };
            let card = container(
                column![
                    self.view_extra_avatar(&call.peer_jid, &display, call.is_group, 76.0),
                    text(display).size(22).color(pal.text_primary),
                    text(format!(
                        "{outcome_label} • {}{duration_str}",
                        format_receipt_timestamp(call.start_time, now_date)
                    ))
                    .size(13)
                    .color(pal.text_muted),
                    Space::new().height(8.0),
                    row![
                        button(
                            row![
                                icons::icon(icons::PHONE, 15.0, Color::BLACK),
                                text("Ligar").size(13).color(Color::BLACK),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::StartCallWith {
                            peer_jid: call.peer_jid.clone(),
                            is_video: false,
                        })
                        .padding([9, 18])
                        .style(accent_pill_button_style),
                        button(
                            row![
                                icons::icon(icons::VIDEO_CALL, 16.0, pal.text_primary),
                                text("Vídeo").size(13).color(pal.text_primary),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::StartCallWith {
                            peer_jid: call.peer_jid.clone(),
                            is_video: true,
                        })
                        .padding([9, 18])
                        .style(secondary_pill_button_style),
                        button(
                            row![
                                icons::icon(icons::CHAT_BUBBLE, 15.0, pal.text_primary),
                                text("Conversar").size(13).color(pal.text_primary),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::ChatFromCall(call.peer_jid.clone()))
                        .padding([9, 18])
                        .style(secondary_pill_button_style),
                    ]
                    .spacing(10),
                ]
                .spacing(10)
                .align_x(Alignment::Center),
            )
            .padding(28)
            .style(modal_card_style);
            card.into()
        } else {
            let action_btn = |icon_bytes: &'static [u8], label: &'static str, msg: Message| {
                button(
                    column![
                        container(icons::icon(icon_bytes, 22.0, pal.text_primary))
                            .width(Length::Fixed(52.0))
                            .height(Length::Fixed(52.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .style(move |_| container::Style {
                                background: Some(Background::Color(pal.bg_surface)),
                                border: Border {
                                    color: pal.border_subtle,
                                    width: 1.0,
                                    radius: 16.0.into(),
                                },
                                ..Default::default()
                            }),
                        text(label)
                            .size(12.5)
                            .color(pal.text_muted)
                            .wrapping(text::Wrapping::None),
                    ]
                    .spacing(8)
                    .align_x(Alignment::Center),
                )
                .on_press(msg)
                .padding(8)
                .style(icon_ghost_button_style)
            };

            let mut center_col = column![
                container(icons::icon(icons::PHONE, 34.0, ACCENT_BRIGHT))
                    .width(Length::Fixed(74.0))
                    .height(Length::Fixed(74.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |_| avatar_circle_style(pal.bg_surface, 37.0)),
                text("Ligações de voz e vídeo").size(24).color(pal.text_primary),
                text("Faça ligações seguras e em alta qualidade com seus contatos.")
                    .size(13.5)
                    .color(pal.text_muted),
                Space::new().height(10.0),
                row![
                    action_btn(
                        icons::PHONE,
                        "Iniciar ligação",
                        Message::OpenNewCallModal { is_video: false }
                    ),
                    action_btn(
                        icons::LINK,
                        "Novo link de ligação",
                        Message::CreateCallLink { is_video: false }
                    ),
                    action_btn(
                        icons::VIDEO_CALL,
                        "Ligar para um telefone",
                        Message::OpenNewCallModal { is_video: true }
                    ),
                ]
                .spacing(22)
                .align_y(Alignment::Start),
            ]
            .spacing(12)
            .align_x(Alignment::Center);

            if let Some(link) = &self.last_call_link {
                center_col = center_col.push(
                    container(
                        row![
                            icons::icon(icons::LINK, 14.0, ACCENT_BRIGHT),
                            text(link).size(12.5).color(pal.link_color),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([6, 12])
                    .style(info_section_card_style),
                );
            }

            center_col.into()
        };

        let footer = row![
            icons::icon(icons::LOCK, 12.0, pal.text_subtle),
            text("Suas ligações pessoais são protegidas com criptografia de ponta a ponta.")
                .size(11.5)
                .color(pal.text_subtle),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        container(
            column![
                Space::new().height(Length::Fill),
                container(body).width(Length::Fill).align_x(Alignment::Center),
                Space::new().height(Length::Fill),
                container(footer)
                    .padding(iced::Padding {
                        top: 0.0,
                        right: 0.0,
                        bottom: 20.0,
                        left: 0.0,
                    })
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(chat_canvas_style)
        .into()
    }

    // ---- Status Tab ----

    fn view_status_sidebar(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let now_date = Local::now().date_naive();

        let header = container(
            row![
                text("Status").size(20).color(pal.text_primary),
                Space::new().width(Length::Fill),
                button(
                    container(icons::icon(icons::NEW_CHAT, 19.0, pal.text_muted))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::OpenTextStatusComposer)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(icon_ghost_button_style),
            ]
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([12, 16]);

        let mut list = column![]
            .spacing(4)
            .padding(iced::Padding {
                top: 4.0,
                right: 10.0,
                bottom: 10.0,
                left: 8.0,
            })
            .width(Length::Fill);

        // Meu status
        let my_group = self.status_groups.iter().find(|g| g.is_me);
        let my_avatar_base = self.view_own_avatar_circle(44.0);
        let my_avatar_with_plus = Stack::new()
            .width(Length::Fixed(48.0))
            .height(Length::Fixed(48.0))
            .push(
                container(my_avatar_base)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .push(
                container(
                    container(icons::icon(icons::NEW_CHAT, 11.0, Color::BLACK))
                        .width(Length::Fixed(18.0))
                        .height(Length::Fixed(18.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style({
                            let bg_sb = pal.bg_sidebar;
                            move |_| container::Style {
                                background: Some(Background::Color(ACCENT_BRIGHT)),
                                border: Border {
                                    color: bg_sb,
                                    width: 2.0,
                                    radius: 9.0.into(),
                                },
                                ..Default::default()
                            }
                        }),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(Alignment::End),
            );
        let (my_sub, my_msg) = if let Some(me) = my_group {
            (
                format!(
                    "{} • {}",
                    if me.items.len() == 1 {
                        "1 atualização".to_string()
                    } else {
                        format!("{} atualizações", me.items.len())
                    },
                    format_chat_list_time(me.latest_timestamp, now_date)
                ),
                Message::OpenStatusGroup(me.sender_jid.clone()),
            )
        } else {
            (
                "Clique para adicionar atualização".to_string(),
                Message::OpenTextStatusComposer,
            )
        };
        list = list.push(
            button(
                row![
                    my_avatar_with_plus,
                    column![
                        text("Meu status").size(14.5).color(pal.text_primary),
                        text(my_sub).size(12.5).color(pal.text_muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .on_press(my_msg)
            .padding([8, 10])
            .width(Length::Fill)
            .style(menu_item_style),
        );

        let recent_groups: Vec<&StatusContactGroup> = self
            .status_groups
            .iter()
            .filter(|g| !g.is_me && g.unviewed_count > 0)
            .collect();
        let viewed_groups: Vec<&StatusContactGroup> = self
            .status_groups
            .iter()
            .filter(|g| !g.is_me && g.unviewed_count == 0)
            .collect();

        if !recent_groups.is_empty() {
            list = list.push(Space::new().height(8.0)).push(
                container(text("RECENTE").size(11.5).color(WA_GREEN)).padding([4, 10]),
            );
            for g in recent_groups {
                list = list.push(self.view_status_contact_row(g, StatusRingState::Unviewed, now_date));
            }
        }

        if !viewed_groups.is_empty() {
            list = list.push(Space::new().height(8.0)).push(
                container(text("VISTO").size(11.5).color(pal.text_muted)).padding([4, 10]),
            );
            for g in viewed_groups {
                list = list.push(self.view_status_contact_row(g, StatusRingState::Viewed, now_date));
            }
        }

        if self.status_groups.iter().all(|g| g.is_me) {
            list = list.push(
                container(
                    text("Nenhuma atualização recente de seus contatos.")
                        .size(13)
                        .color(pal.text_muted),
                )
                .padding(24)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }

        container(
            column![
                header,
                h_divider(),
                scrollable(list)
                    .direction(thin_scrollbar_direction())
                    .style(thin_scrollable_style)
                    .height(Length::Fill)
                    .width(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fixed(360.0))
        .height(Length::Fill)
        .style(sidebar_style)
        .into()
    }

    fn view_status_contact_row<'a>(
        &'a self,
        group: &'a StatusContactGroup,
        ring: StatusRingState,
        now_date: NaiveDate,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let name = safe_display_name(&group.sender_name, &group.sender_jid);
        let base_avatar = self.view_extra_avatar(&group.sender_jid, &name, false, 40.0);
        let ringed = view_avatar_with_status_ring(base_avatar, 40.0, ring, pal.bg_sidebar);
        let time_str = format_chat_list_time(group.latest_timestamp, now_date);
        button(
            row![
                ringed,
                column![
                    text(truncate_chars(&name, 24))
                        .size(14.5)
                        .color(pal.text_primary)
                        .wrapping(text::Wrapping::None),
                    text(time_str)
                        .size(12.5)
                        .color(pal.text_muted)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .on_press(Message::OpenStatusGroup(group.sender_jid.clone()))
        .padding([8, 10])
        .width(Length::Fill)
        .style(menu_item_style)
        .into()
    }

    fn view_status_main_panel(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let action_btn = |icon_bytes: &'static [u8], label: &'static str, msg: Message| {
            button(
                column![
                    container(icons::icon(icon_bytes, 22.0, pal.text_primary))
                        .width(Length::Fixed(56.0))
                        .height(Length::Fixed(56.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| container::Style {
                            background: Some(Background::Color(pal.bg_surface)),
                            border: Border {
                                color: pal.border_subtle,
                                width: 1.0,
                                radius: 28.0.into(),
                            },
                            ..Default::default()
                        }),
                    text(label).size(12.5).color(pal.text_muted),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .on_press(msg)
            .padding(8)
            .style(icon_ghost_button_style)
        };

        container(
            column![
                container(icons::icon(icons::STATUS_RING, 36.0, ACCENT_BRIGHT))
                    .width(Length::Fixed(76.0))
                    .height(Length::Fixed(76.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |_| avatar_circle_style(pal.bg_surface, 38.0)),
                text("Compartilhe atualizações de status")
                    .size(23)
                    .color(pal.text_primary),
                text("Compartilhe fotos, vídeos e textos que desaparecem após 24 horas.")
                    .size(13.5)
                    .color(pal.text_muted),
                Space::new().height(12.0),
                row![
                    action_btn(
                        icons::EDIT,
                        "Status de texto",
                        Message::OpenTextStatusComposer
                    ),
                    action_btn(
                        icons::PREVIEW_PHOTO,
                        "Foto e vídeo",
                        Message::PickStatusMedia
                    ),
                ]
                .spacing(28),
            ]
            .spacing(12)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(chat_canvas_style)
        .into()
    }

    fn view_status_viewer<'a>(&'a self, viewer: &'a StatusViewerState) -> Element<'a, Message> {
        let now_date = Local::now().date_naive();
        let Some(group) = self
            .status_groups
            .iter()
            .find(|g| g.sender_jid == viewer.sender_jid)
        else {
            return Space::new().into();
        };
        let Some(item) = group.items.get(viewer.item_idx) else {
            return Space::new().into();
        };

        // Smooth animated segmented progress bars
        let active_frac = (viewer.elapsed_secs / viewer.duration_secs.max(0.5)).clamp(0.0, 1.0) as f32;
        let mut segments = row![].spacing(4).width(Length::Fixed(480.0));
        for i in 0..group.items.len() {
            let track_color = Color::from_rgba(1.0, 1.0, 1.0, 0.30);
            let seg: Element<'a, Message> = if i < viewer.item_idx {
                container(Space::new().width(Length::Fill).height(3.0))
                    .width(Length::Fill)
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::WHITE)),
                        border: Border {
                            radius: 2.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .into()
            } else if i == viewer.item_idx {
                let filled_w = (active_frac * 1000.0).round().max(1.0) as u16;
                let rem_w = (1000u16).saturating_sub(filled_w);
                let mut bar = row![
                    container(Space::new().width(Length::Fill).height(3.0))
                        .width(Length::FillPortion(filled_w))
                        .style(|_| container::Style {
                            background: Some(Background::Color(Color::WHITE)),
                            border: Border {
                                radius: 2.0.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        }),
                ]
                .width(Length::Fill);
                if rem_w > 0 {
                    bar = bar.push(Space::new().width(Length::FillPortion(rem_w)).height(3.0));
                }
                container(bar)
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(track_color)),
                        border: Border {
                            radius: 2.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .into()
            } else {
                container(Space::new().width(Length::Fill).height(3.0))
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(track_color)),
                        border: Border {
                            radius: 2.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .into()
            };
            segments = segments.push(seg);
        }

        let author = safe_display_name(&group.sender_name, &group.sender_jid);
        let pause_btn = button(
            container(icons::icon(
                if viewer.paused {
                    icons::PLAY
                } else {
                    icons::PAUSE
                },
                18.0,
                Color::WHITE,
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .on_press(Message::StatusTogglePause)
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .padding(0)
        .style(icon_ghost_button_style);

        let mute_btn = button(
            container(icons::icon(
                if self.status_muted {
                    icons::MUTE
                } else {
                    icons::VOLUME
                },
                18.0,
                Color::WHITE,
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .on_press(Message::StatusToggleMute)
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .padding(0)
        .style(icon_ghost_button_style);

        let top_bar = row![
            self.view_extra_avatar(&group.sender_jid, &author, false, 38.0),
            column![
                text(author).size(15).color(Color::WHITE),
                text(format_receipt_timestamp(item.timestamp, now_date))
                    .size(12)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.78)),
            ]
            .spacing(1)
            .width(Length::Fill),
            pause_btn,
            mute_btn,
            button(icons::icon(icons::CLOSE, 22.0, Color::WHITE))
                .on_press(Message::CloseStatusViewer)
                .padding(6)
                .style(icon_ghost_button_style),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fixed(480.0));

        let center_content = self.view_status_item_content(viewer, item);

        let nav_row = row![
            button(
                container(icons::icon(icons::CHEVRON_LEFT, 24.0, Color::WHITE))
                    .width(Length::Fixed(44.0))
                    .height(Length::Fixed(44.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(media_circle_overlay_style),
            )
            .on_press(Message::StatusViewerPrev)
            .padding(0)
            .style(icon_ghost_button_style),
            container(center_content)
                .width(Length::Fixed(480.0))
                .height(Length::Fixed(470.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            button(
                container(icons::icon(icons::CHEVRON_RIGHT, 24.0, Color::WHITE))
                    .width(Length::Fixed(44.0))
                    .height(Length::Fixed(44.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(media_circle_overlay_style),
            )
            .on_press(Message::StatusViewerNext)
            .padding(0)
            .style(icon_ghost_button_style),
        ]
        .spacing(18)
        .align_y(Alignment::Center);

        // Quick reaction emojis + Reply input
        let mut react_row = row![].spacing(6).align_y(Alignment::Center);
        for em in STATUS_QUICK_REACTIONS {
            react_row = react_row.push(
                button(
                    container(text(em).size(20))
                        .width(Length::Fixed(34.0))
                        .height(Length::Fixed(34.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::StatusReact(em.to_string()))
                .padding(0)
                .style(icon_ghost_button_style),
            );
        }

        let reply_bar = container(
            row![
                text_input("Responder...", &viewer.reply_text)
                    .id(iced::widget::Id::new(STATUS_REPLY_ID))
                    .on_input(Message::StatusReplyChanged)
                    .on_submit(Message::StatusSendReply)
                    .padding([8, 12])
                    .size(13.5)
                    .style(|_, _| text_input::Style {
                        background: Background::Color(Color::TRANSPARENT),
                        border: Border::default(),
                        icon: Color::WHITE,
                        placeholder: Color::from_rgba(1.0, 1.0, 1.0, 0.55),
                        value: Color::WHITE,
                        selection: Color::from_rgba(0.129, 0.753, 0.388, 0.45),
                    })
                    .width(Length::Fill),
                button(
                    container(icons::icon(icons::SEND, 16.0, Color::BLACK))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::StatusSendReply)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(|_, status| accent_circle_button_style(17.0, status)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([3, 6])
        .width(Length::Fixed(480.0))
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.12))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.22),
                width: 1.0,
                radius: 22.0.into(),
            },
            ..Default::default()
        });

        let footer = column![react_row, reply_bar]
            .spacing(8)
            .align_x(Alignment::Center);

        container(
            column![segments, top_bar, nav_row, footer]
                .spacing(10)
                .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.03, 0.04, 0.04, 0.96))),
            ..Default::default()
        })
        .into()
    }

    fn view_status_item_content<'a>(
        &'a self,
        viewer: &'a StatusViewerState,
        item: &'a StatusItem,
    ) -> Element<'a, Message> {
        match item.kind {
            StatusMediaKind::Text => {
                let bg = color_from_argb(item.bg_argb.unwrap_or(STATUS_BG_COLORS[0]));
                container(
                    text(item.body.replace("@lid", ""))
                        .size(26)
                        .color(Color::WHITE),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(32)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border {
                        radius: 16.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into()
            }
            StatusMediaKind::Image => {
                let path = item.media_path.as_deref().or(item.thumb_path.as_deref());
                let media_el: Element<'a, Message> = if let Some(p) = path
                    && let Some(handle) = self.media_handles.get(p)
                {
                    image(handle.clone())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .content_fit(ContentFit::Contain)
                        .into()
                } else {
                    column![
                        icons::icon(icons::PREVIEW_PHOTO, 42.0, Color::from_rgba(1.0, 1.0, 1.0, 0.6)),
                        text("Carregando imagem do status...")
                            .size(13)
                            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.75)),
                    ]
                    .spacing(10)
                    .align_x(Alignment::Center)
                    .into()
                };
                let mut col = column![
                    container(media_el)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                ]
                .spacing(8);
                if !item.body.trim().is_empty() {
                    col = col.push(
                        container(text(item.body.replace("@lid", "")).size(14).color(Color::WHITE))
                            .padding([8, 14])
                            .width(Length::Fill)
                            .align_x(Alignment::Center)
                            .style(|_| container::Style {
                                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.55))),
                                border: Border {
                                    radius: 10.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }),
                    );
                }
                col.width(Length::Fill).height(Length::Fill).into()
            }
            StatusMediaKind::Video => {
                let frame_el: Element<'a, Message> = if let Some(ref handle) = viewer.current_frame {
                    let img = image(handle.clone())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .content_fit(ContentFit::Contain);
                    mouse_area(img)
                        .interaction(iced::mouse::Interaction::Pointer)
                        .on_press(Message::StatusTogglePause)
                        .into()
                } else if let Some(tp) = item.thumb_path.as_deref()
                    && let Some(handle) = self.media_handles.get(tp)
                {
                    Stack::new()
                        .push(
                            image(handle.clone())
                                .width(Length::Fill)
                                .height(Length::Fill)
                                .content_fit(ContentFit::Contain),
                        )
                        .push(
                            container(
                                container(text("Carregando vídeo...").size(12.5).color(Color::WHITE))
                                    .padding([6, 14])
                                    .style(|_| container::Style {
                                        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.6))),
                                        border: Border {
                                            radius: 14.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                            )
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                        )
                        .into()
                } else {
                    container(
                        column![
                            icons::icon(icons::PREVIEW_VIDEO, 52.0, Color::WHITE),
                            text("Baixando vídeo do status...")
                                .size(13)
                                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.78)),
                        ]
                        .spacing(10)
                        .align_x(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgb(0.08, 0.09, 0.10))),
                        border: Border {
                            radius: 14.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .into()
                };

                let mut video_stack = Stack::new()
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .push(frame_el);
                if viewer.paused && viewer.video_player.is_some() {
                    video_stack = video_stack.push(
                        container(
                            container(icons::icon(icons::PLAY, 28.0, Color::WHITE))
                                .width(Length::Fixed(58.0))
                                .height(Length::Fixed(58.0))
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center)
                                .style(media_circle_overlay_style),
                        )
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                    );
                }

                let mut col = column![
                    container(video_stack)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                ]
                .spacing(6);

                if !item.body.trim().is_empty() {
                    col = col.push(
                        container(text(item.body.replace("@lid", "")).size(14).color(Color::WHITE))
                            .padding([6, 14])
                            .width(Length::Fill)
                            .align_x(Alignment::Center)
                            .style(|_| container::Style {
                                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.55))),
                                border: Border {
                                    radius: 10.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }),
                    );
                }
                col.width(Length::Fill).height(Length::Fill).into()
            }
        }
    }

    fn view_status_composer_modal<'a>(
        &'a self,
        comp: &'a StatusComposerState,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let bg_color = color_from_argb(comp.bg_argb);

        let card_body: Element<'a, Message> = match &comp.mode {
            StatusComposerMode::Text => {
                let mut swatches = row![].spacing(8);
                for &argb in &STATUS_BG_COLORS {
                    let c = color_from_argb(argb);
                    let selected = comp.bg_argb == argb;
                    swatches = swatches.push(
                        button(Space::new().width(24.0).height(24.0))
                            .on_press(Message::StatusComposerBgSelected(argb))
                            .padding(0)
                            .style(move |_, _| button::Style {
                                background: Some(Background::Color(c)),
                                border: Border {
                                    color: if selected {
                                        Color::WHITE
                                    } else {
                                        Color::TRANSPARENT
                                    },
                                    width: if selected { 2.5 } else { 0.0 },
                                    radius: 12.0.into(),
                                },
                                ..Default::default()
                            }),
                    );
                }

                column![
                    row![
                        text("Novo status de texto").size(17).color(pal.text_primary),
                        Space::new().width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, pal.text_muted))
                            .on_press(Message::CloseStatusComposer)
                            .padding(4)
                            .style(icon_ghost_button_style),
                    ]
                    .align_y(Alignment::Center),
                    container(
                        text_input("Digite um status...", &comp.text_or_caption)
                            .on_input(Message::StatusComposerTextChanged)
                            .on_submit(Message::SubmitStatusComposer)
                            .padding(14)
                            .size(20)
                            .style(|_, _| text_input::Style {
                                background: Background::Color(Color::TRANSPARENT),
                                border: Border::default(),
                                icon: Color::WHITE,
                                placeholder: Color::from_rgba(1.0, 1.0, 1.0, 0.65),
                                value: Color::WHITE,
                                selection: Color::from_rgba(1.0, 1.0, 1.0, 0.30),
                            }),
                    )
                    .width(Length::Fill)
                    .height(Length::Fixed(180.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(bg_color)),
                        border: Border {
                            radius: 14.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    swatches,
                    row![
                        Space::new().width(Length::Fill),
                        button(text("Cancelar").size(13).color(pal.text_primary))
                            .on_press(Message::CloseStatusComposer)
                            .padding([8, 16])
                            .style(secondary_pill_button_style),
                        button(
                            row![
                                icons::icon(icons::SEND, 14.0, Color::BLACK),
                                text("Publicar").size(13).color(Color::BLACK),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::SubmitStatusComposer)
                        .padding([8, 18])
                        .style(accent_pill_button_style),
                    ]
                    .spacing(10),
                ]
                .spacing(14)
                .into()
            }
            StatusComposerMode::Media {
                file_path,
                is_video,
            } => {
                let preview: Element<'a, Message> = if !is_video
                    && let Some(handle) = self.media_handles.get(file_path)
                {
                    image(handle.clone())
                        .width(Length::Fill)
                        .height(Length::Fixed(240.0))
                        .content_fit(ContentFit::Contain)
                        .into()
                } else {
                    container(
                        column![
                            icons::icon(
                                if *is_video {
                                    icons::PREVIEW_VIDEO
                                } else {
                                    icons::PREVIEW_PHOTO
                                },
                                40.0,
                                pal.text_muted,
                            ),
                            text(file_name_from_path(file_path))
                                .size(13)
                                .color(pal.text_primary),
                        ]
                        .spacing(8)
                        .align_x(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .height(Length::Fixed(180.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(info_section_card_style)
                    .into()
                };

                column![
                    row![
                        text(if *is_video {
                            "Publicar vídeo no status"
                        } else {
                            "Publicar foto no status"
                        })
                        .size(17)
                        .color(pal.text_primary),
                        Space::new().width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, pal.text_muted))
                            .on_press(Message::CloseStatusComposer)
                            .padding(4)
                            .style(icon_ghost_button_style),
                    ]
                    .align_y(Alignment::Center),
                    preview,
                    text_input("Adicionar legenda (opcional)", &comp.text_or_caption)
                        .on_input(Message::StatusComposerTextChanged)
                        .on_submit(Message::SubmitStatusComposer)
                        .padding([10, 12])
                        .size(13.5)
                        .style(pill_input_style)
                        .width(Length::Fill),
                    row![
                        Space::new().width(Length::Fill),
                        button(text("Cancelar").size(13).color(pal.text_primary))
                            .on_press(Message::CloseStatusComposer)
                            .padding([8, 16])
                            .style(secondary_pill_button_style),
                        button(
                            row![
                                icons::icon(icons::SEND, 14.0, Color::BLACK),
                                text("Publicar").size(13).color(Color::BLACK),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::SubmitStatusComposer)
                        .padding([8, 18])
                        .style(accent_pill_button_style),
                    ]
                    .spacing(10),
                ]
                .spacing(14)
                .into()
            }
        };

        container(
            container(card_body)
                .width(Length::Fixed(460.0))
                .padding(22)
                .style(modal_card_style),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_BACKDROP)),
            ..Default::default()
        })
        .into()
    }

    // ---- Canais Tab ----

    fn view_channels_sidebar(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let now_date = Local::now().date_naive();

        let header = container(
            row![
                text("Canais").size(20).color(pal.text_primary),
                Space::new().width(Length::Fill),
                button(
                    container(icons::icon(icons::NEW_CHAT, 19.0, Color::BLACK))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::OpenFollowChannelModal)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(|_, status| accent_circle_button_style(17.0, status)),
            ]
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([12, 16]);

        let search_pill = container(
            row![
                icons::icon(icons::SEARCH, 16.0, pal.text_muted),
                text_input("Pesquisar canais", &self.channels_search)
                    .on_input(Message::ChannelsSearchChanged)
                    .padding([6, 4])
                    .size(13)
                    .style(borderless_input_style)
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([2, 12])
        .width(Length::Fill)
        .style(search_pill_style);

        let needle = self.channels_search.trim().to_lowercase();
        let mut list = column![]
            .spacing(2)
            .padding(iced::Padding {
                top: 8.0,
                right: 10.0,
                bottom: 8.0,
                left: 8.0,
            })
            .width(Length::Fill);
        let mut count = 0usize;
        for ch in &self.channels {
            if !needle.is_empty()
                && !ch.name.to_lowercase().contains(&needle)
                && !ch.last_message.to_lowercase().contains(&needle)
            {
                continue;
            }
            count += 1;
            let is_selected = self.selected_channel_jid.as_deref() == Some(ch.jid.as_str());
            let name = safe_display_name(&ch.name, &ch.jid);
            let date_str = format_chat_list_time(ch.last_timestamp, now_date);
            let mut top_row = row![
                text(truncate_chars(&name, 22))
                    .size(14.5)
                    .color(pal.text_primary)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(4)
            .align_y(Alignment::Center);
            if ch.is_verified {
                top_row = top_row.push(icons::icon(icons::VERIFIED_BADGE, 14.0, ACCENT_BRIGHT));
            }
            top_row = top_row
                .push(Space::new().width(Length::Fill))
                .push(text(date_str).size(11.5).color(pal.text_muted));

            let preview = collapse_preview_whitespace(&ch.last_message);
            let channel_subtitle = if !preview.is_empty() {
                truncate_chars(&preview, 32)
            } else if ch.subscriber_count > 0 {
                format_subscriber_count(ch.subscriber_count)
            } else if let Some(desc) = ch
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                truncate_chars(desc, 32)
            } else {
                "Canal".to_string()
            };
            let mut bottom_row = row![
                container(
                    text(channel_subtitle)
                        .size(12.5)
                        .color(pal.text_muted)
                        .wrapping(text::Wrapping::None),
                )
                .width(Length::Fill)
                .clip(true),
            ]
            .spacing(4)
            .align_y(Alignment::Center);
            if ch.is_muted {
                bottom_row = bottom_row.push(icons::icon(icons::MUTE, 13.5, pal.text_subtle));
            }
            if ch.unread_count > 0 {
                bottom_row = bottom_row.push(
                    container(text(ch.unread_count.to_string()).size(11).color(Color::BLACK))
                        .height(Length::Fixed(18.0))
                        .padding([0, 5])
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(unread_badge_style),
                );
            }

            let row_content = row![
                self.view_extra_avatar(&ch.jid, &name, false, 44.0),
                column![top_row, bottom_row].spacing(3).width(Length::Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .width(Length::Fill);

            list = list.push(
                button(row_content)
                    .on_press(Message::SelectChannel(ch.jid.clone()))
                    .padding([8, 10])
                    .width(Length::Fill)
                    .style(move |theme, status| chat_item_style(theme, is_selected, status)),
            );
        }

        if count == 0 {
            list = list.push(
                container(
                    text("Nenhum canal seguido ainda.\nClique em '+' para seguir um canal.")
                        .size(13)
                        .color(pal.text_muted),
                )
                .padding(24)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }

        container(
            column![
                header,
                container(search_pill).padding([0, 12]),
                scrollable(list)
                    .direction(thin_scrollbar_direction())
                    .style(thin_scrollable_style)
                    .height(Length::Fill)
                    .width(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fixed(360.0))
        .height(Length::Fill)
        .style(sidebar_style)
        .into()
    }

    fn view_channels_main_panel(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let now_date = Local::now().date_naive();

        let Some(ch) = self
            .selected_channel_jid
            .as_deref()
            .and_then(|sel_jid| self.channels.iter().find(|c| c.jid == sel_jid))
        else {
            return container(
                column![
                    container(icons::icon(icons::CHANNELS, 36.0, ACCENT_BRIGHT))
                        .width(Length::Fixed(76.0))
                        .height(Length::Fixed(76.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| avatar_circle_style(pal.bg_surface, 38.0)),
                    text("Acompanhe seus canais favoritos")
                        .size(23)
                        .color(pal.text_primary),
                    text("Receba novidades de criadores, marcas e organizações direto aqui.")
                        .size(13.5)
                        .color(pal.text_muted),
                    Space::new().height(8.0),
                    button(text("Seguir canal").size(13).color(Color::BLACK))
                        .on_press(Message::OpenFollowChannelModal)
                        .padding([9, 20])
                        .style(accent_pill_button_style),
                ]
                .spacing(12)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(chat_canvas_style)
            .into();
        };

        let ch_name = safe_display_name(&ch.name, &ch.jid);
        let mut title_row = row![text(ch_name.clone()).size(16).color(pal.text_primary)]
            .spacing(5)
            .align_y(Alignment::Center);
        if ch.is_verified {
            title_row = title_row.push(icons::icon(icons::VERIFIED_BADGE, 15.0, ACCENT_BRIGHT));
        }

        let header_subtitle = if ch.subscriber_count > 0 {
            format_subscriber_count(ch.subscriber_count)
        } else if let Some(desc) = ch
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            truncate_chars(desc, 64)
        } else {
            "Canal".to_string()
        };
        let header = container(
            row![
                self.view_extra_avatar(&ch.jid, &ch_name, false, 40.0),
                column![
                    title_row,
                    text(header_subtitle)
                        .size(12)
                        .color(pal.text_muted),
                ]
                .spacing(1)
                .width(Length::Fill),
                button(
                    row![
                        icons::icon(
                            if ch.is_muted {
                                icons::BELL
                            } else {
                                icons::BELL_OFF
                            },
                            15.0,
                            pal.text_primary,
                        ),
                        text(if ch.is_muted { "Ativar som" } else { "Silenciar" })
                            .size(12.5)
                            .color(pal.text_primary),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::ToggleChannelMute {
                    channel_jid: ch.jid.clone(),
                    muted: !ch.is_muted,
                })
                .padding([7, 12])
                .style(secondary_pill_button_style),
                button(text("Deixar de seguir").size(12.5).color(DANGER))
                    .on_press(Message::LeaveChannel(ch.jid.clone()))
                    .padding([7, 12])
                    .style(|theme, status| danger_outline_button_style(theme, true, status)),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .width(Length::Fill)
        .style(header_style);

        let posts = self.channel_posts.get(&ch.jid);
        let mut feed = column![].spacing(12).padding([14, 24]).width(Length::Fill);
        if let Some(posts_vec) = posts
            && !posts_vec.is_empty()
        {
            let mut last_date: Option<NaiveDate> = None;
            for post in posts_vec {
                if let Some(dt) = Local.timestamp_opt(post.timestamp, 0).single() {
                    let post_date = dt.date_naive();
                    if last_date != Some(post_date) {
                        last_date = Some(post_date);
                        let label = format_date_separator(post.timestamp, now_date);
                        if !label.is_empty() {
                            feed = feed.push(
                                container(
                                    container(text(label).size(11.5).color(pal.text_muted))
                                        .padding([4, 12])
                                        .style(date_pill_style),
                                )
                                .width(Length::Fill)
                                .padding([6, 0])
                                .align_x(Alignment::Center),
                            );
                        }
                    }
                }

                let mut card_col = column![].spacing(8);
                let clean_body = formatting::strip_media_tag_prefix(&post.body);
                let is_video_post = matches!(post.media_kind, Some(ChatMediaKind::Video));
                let hd_path = post
                    .local_path
                    .as_deref()
                    .filter(|p| !p.is_empty() && Path::new(p).exists());
                let media_handle = hd_path
                    .and_then(|p| self.media_handles.get(p))
                    .or_else(|| {
                        post.thumb_path
                            .as_deref()
                            .and_then(|p| self.media_handles.get(p))
                    });

                if is_video_post {
                    let preview_el: Element<'_, Message> = if let Some(handle) = media_handle {
                        image(handle.clone())
                            .width(Length::Fixed(CHANNEL_MEDIA_MAX_WIDTH))
                            .height(Length::Fixed(280.0))
                            .content_fit(ContentFit::Cover)
                            .into()
                    } else {
                        container(icons::icon(icons::VIDEO, 40.0, pal.text_subtle))
                            .width(Length::Fixed(CHANNEL_MEDIA_MAX_WIDTH))
                            .height(Length::Fixed(220.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .style(media_placeholder_bg_style)
                            .into()
                    };
                    let overlay_btn: Element<'_, Message> = if let Some(lp) = hd_path {
                        button(
                            container(icons::icon(icons::PLAY, 28.0, Color::WHITE))
                                .width(Length::Fixed(56.0))
                                .height(Length::Fixed(56.0))
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center)
                                .style(media_circle_overlay_style),
                        )
                        .on_press(Message::OpenVideoModal {
                            local_path: lp.to_string(),
                            caption: (!clean_body.trim().is_empty()).then(|| clean_body.clone()),
                            is_gif: false,
                        })
                        .padding(0)
                        .style(icon_ghost_button_style)
                        .into()
                    } else {
                        container(
                            text("Baixando vídeo...")
                                .size(12)
                                .color(Color::WHITE),
                        )
                        .padding([6, 12])
                        .style(media_circle_overlay_style)
                        .into()
                    };
                    let video_stack = Stack::new().push(preview_el).push(
                        container(overlay_btn)
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    );
                    card_col = card_col.push(
                        container(video_stack)
                            .width(Length::Fixed(CHANNEL_MEDIA_MAX_WIDTH))
                            .clip(true)
                            .style(move |_| container::Style {
                                border: Border {
                                    radius: 10.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }),
                    );
                } else if let Some(handle) = media_handle {
                    let img_el = image(handle.clone())
                        .width(Length::Fixed(CHANNEL_MEDIA_MAX_WIDTH))
                        .content_fit(ContentFit::Contain);
                    let framed = container(img_el)
                        .max_width(CHANNEL_MEDIA_MAX_WIDTH)
                        .max_height(CHANNEL_MEDIA_MAX_HEIGHT)
                        .clip(true)
                        .style(move |_| container::Style {
                            border: Border {
                                radius: 10.0.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        });
                    if let Some(lp) = hd_path.or(post.thumb_path.as_deref()) {
                        card_col = card_col.push(
                            mouse_area(framed)
                                .interaction(iced::mouse::Interaction::Pointer)
                                .on_press(Message::OpenMediaLightbox {
                                    local_path: lp.to_string(),
                                    caption: (!clean_body.trim().is_empty())
                                        .then(|| clean_body.clone()),
                                    file_name: file_name_from_path(lp),
                                }),
                        );
                    } else {
                        card_col = card_col.push(framed);
                    }
                } else if let Some(kind) = post.media_kind {
                    card_col = card_col.push(
                        row![
                            icons::icon(icons::PREVIEW_PHOTO, 15.0, pal.text_muted),
                            text(kind.label_pt()).size(12.5).color(pal.text_muted),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    );
                }

                if !clean_body.trim().is_empty() {
                    if let Some(url) = formatting::extract_first_url(&clean_body)
                        && let Some(preview) = self.link_previews.get(&url)
                    {
                        card_col = card_col
                            .push(self.view_link_preview_card(preview, CHANNEL_MEDIA_MAX_WIDTH));
                    }
                    card_col = card_col.push(
                        self.view_formatted_message_text(&clean_body),
                    );
                }

                let mut meta_row = row![
                    text(format_clock_time(post.timestamp))
                        .size(11.5)
                        .color(pal.text_muted),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .width(Length::Fill);

                if post.views_count > 0 {
                    meta_row = meta_row.push(
                        text(format!(
                            "{} visualizações",
                            format_compact_count(post.views_count)
                        ))
                        .size(11.5)
                        .color(pal.text_subtle),
                    );
                }
                meta_row = meta_row.push(Space::new().width(Length::Fill));
                meta_row = meta_row.push(
                    button(
                        row![
                            icons::icon(icons::FORWARD, 13.0, pal.text_muted),
                            text("Encaminhar").size(11.5).color(pal.text_muted),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::OpenForwardChannelPost {
                        channel_jid: ch.jid.clone(),
                        post_id: post.id.clone(),
                    })
                    .padding([4, 8])
                    .style(ghost_pill_button_style),
                );

                card_col = card_col.push(meta_row);

                // Clickable reaction pills + compact quick-react bar
                let server_id = post.server_id.unwrap_or(0);
                let mut reacts = row![].spacing(6).align_y(Alignment::Center);
                for (emoji, cnt) in &post.reactions {
                    let is_mine = post.my_reaction.as_deref() == Some(emoji.as_str());
                    let bg = if is_mine {
                        pal.bg_chip_active
                    } else {
                        pal.bg_surface
                    };
                    let border_col = if is_mine {
                        WA_GREEN
                    } else {
                        pal.border_subtle
                    };
                    let txt_col = if is_mine {
                        ACCENT_BRIGHT
                    } else {
                        pal.text_primary
                    };
                    reacts = reacts.push(
                        button(
                            text(format!("{emoji} {}", format_compact_count(*cnt)))
                                .size(12)
                                .color(txt_col),
                        )
                        .on_press(Message::ChannelReactPost {
                            channel_jid: ch.jid.clone(),
                            server_id,
                            post_id: post.id.clone(),
                            emoji: emoji.clone(),
                        })
                        .padding([3, 9])
                        .style(move |_, _| button::Style {
                            background: Some(Background::Color(bg)),
                            border: Border {
                                color: border_col,
                                width: 1.0,
                                radius: 12.0.into(),
                            },
                            text_color: txt_col,
                            ..Default::default()
                        }),
                    );
                }
                if post.reactions.is_empty() {
                    for q_em in ["👍", "❤️", "😂", "🔥"] {
                        reacts = reacts.push(
                            button(text(q_em).size(13))
                                .on_press(Message::ChannelReactPost {
                                    channel_jid: ch.jid.clone(),
                                    server_id,
                                    post_id: post.id.clone(),
                                    emoji: q_em.to_string(),
                                })
                                .padding([2, 6])
                                .style(ghost_pill_button_style),
                        );
                    }
                }
                card_col = card_col.push(reacts);

                feed = feed.push(
                    container(card_col)
                        .max_width(CHANNEL_MEDIA_MAX_WIDTH + 32.0)
                        .padding(14)
                        .style(move |_| container::Style {
                            background: Some(Background::Color(pal.bg_bubble_in)),
                            border: Border {
                                color: pal.border_subtle,
                                width: 1.0,
                                radius: 12.0.into(),
                            },
                            ..Default::default()
                        }),
                );
            }
        } else if self.loading_channel_posts.contains(&ch.jid) {
            feed = feed.push(
                container(
                    text("Carregando publicações...")
                        .size(13.5)
                        .color(pal.text_muted),
                )
                .padding(32)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        } else {
            feed = feed.push(
                container(
                    text("Nenhuma publicação carregada para este canal.")
                        .size(13.5)
                        .color(pal.text_muted),
                )
                .padding(32)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }

        container(
            column![
                header,
                h_divider(),
                scrollable(feed)
                    .direction(thin_scrollbar_direction())
                    .anchor_bottom()
                    .style(thin_scrollable_style)
                    .height(Length::Fill)
                    .width(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(chat_canvas_style)
        .into()
    }

    fn view_follow_channel_modal<'a>(
        &'a self,
        modal: &'a FollowChannelModalState,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        container(
            container(
                column![
                    row![
                        text("Seguir canal").size(17).color(pal.text_primary),
                        Space::new().width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, pal.text_muted))
                            .on_press(Message::CloseFollowChannelModal)
                            .padding(4)
                            .style(icon_ghost_button_style),
                    ]
                    .align_y(Alignment::Center),
                    text("Cole o link de convite, código ou JID (@newsletter) do canal.")
                        .size(13)
                        .color(pal.text_muted),
                    text_input("https://whatsapp.com/channel/...", &modal.input)
                        .on_input(Message::FollowChannelInputChanged)
                        .on_submit(Message::SubmitFollowChannel)
                        .padding([10, 12])
                        .size(13.5)
                        .style(pill_input_style)
                        .width(Length::Fill),
                    row![
                        Space::new().width(Length::Fill),
                        button(text("Cancelar").size(13).color(pal.text_primary))
                            .on_press(Message::CloseFollowChannelModal)
                            .padding([8, 16])
                            .style(secondary_pill_button_style),
                        button(text("Seguir").size(13).color(Color::BLACK))
                            .on_press(Message::SubmitFollowChannel)
                            .padding([8, 18])
                            .style(accent_pill_button_style),
                    ]
                    .spacing(10),
                ]
                .spacing(14),
            )
            .width(Length::Fixed(420.0))
            .padding(22)
            .style(modal_card_style),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_BACKDROP)),
            ..Default::default()
        })
        .into()
    }

    // ---- Comunidades Tab ----

    fn view_communities_sidebar(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let header = container(
            row![
                text("Comunidades").size(20).color(pal.text_primary),
                Space::new().width(Length::Fill),
                button(
                    row![
                        icons::icon(icons::NEW_CHAT, 15.0, Color::BLACK),
                        text("Nova comunidade").size(12).color(Color::BLACK),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::OpenCreateCommunityModal)
                .padding([6, 12])
                .style(accent_pill_button_style),
            ]
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([12, 16]);

        let mut list = column![]
            .spacing(8)
            .padding(iced::Padding {
                top: 8.0,
                right: 10.0,
                bottom: 12.0,
                left: 10.0,
            })
            .width(Length::Fill);

        for comm in &self.communities {
            let is_selected = self.selected_community_jid.as_deref() == Some(comm.jid.as_str());
            let comm_name = safe_display_name(&comm.name, &comm.jid);
            let mut card_col = column![
                button(
                    row![
                        self.view_extra_avatar(&comm.jid, &comm_name, true, 40.0),
                        column![
                            text(truncate_chars(&comm_name, 26))
                                .size(14.5)
                                .color(pal.text_primary)
                                .wrapping(text::Wrapping::None),
                            text(format!("{} grupos", comm.subgroups.len()))
                                .size(12)
                                .color(pal.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::SelectCommunity(comm.jid.clone()))
                .padding([8, 10])
                .width(Length::Fill)
                .style(move |theme, status| chat_item_style(theme, is_selected, status)),
            ]
            .spacing(2);

            for sg in &comm.subgroups {
                let sg_name = if sg.is_announcement {
                    "Avisos".to_string()
                } else {
                    safe_display_name(&sg.name, &sg.jid)
                };
                let action_el: Element<'_, Message> = if sg.joined {
                    text(format!("{} membros", sg.participant_count))
                        .size(11.5)
                        .color(pal.text_subtle)
                        .into()
                } else {
                    button(text("Entrar").size(11.5).color(Color::BLACK))
                        .on_press(Message::JoinCommunitySubgroup {
                            community_jid: comm.jid.clone(),
                            subgroup_jid: sg.jid.clone(),
                        })
                        .padding([4, 10])
                        .style(accent_pill_button_style)
                        .into()
                };
                let sg_row = row![
                    container(icons::icon(
                        if sg.is_announcement {
                            icons::CHANNELS
                        } else {
                            icons::GROUPS
                        },
                        16.0,
                        if sg.is_announcement {
                            ACCENT_BRIGHT
                        } else {
                            pal.text_muted
                        },
                    ))
                    .width(Length::Fixed(30.0))
                    .height(Length::Fixed(30.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |_| avatar_circle_style(pal.bg_surface, 15.0)),
                    text(truncate_chars(&sg_name, 22))
                        .size(13.5)
                        .color(pal.text_primary)
                        .width(Length::Fill)
                        .wrapping(text::Wrapping::None),
                    action_el,
                ]
                .spacing(10)
                .align_y(Alignment::Center);

                if sg.joined {
                    card_col = card_col.push(
                        button(sg_row)
                            .on_press(Message::OpenChatFromCommunity(sg.jid.clone()))
                            .padding([6, 12])
                            .width(Length::Fill)
                            .style(menu_item_style),
                    );
                } else {
                    card_col = card_col.push(container(sg_row).padding([6, 12]).width(Length::Fill));
                }
            }

            list = list.push(
                container(card_col)
                    .padding(6)
                    .width(Length::Fill)
                    .style(info_section_card_style),
            );
        }

        if self.communities.is_empty() {
            list = list.push(
                container(
                    text("Nenhuma comunidade sincronizada ainda.")
                        .size(13)
                        .color(pal.text_muted),
                )
                .padding(24)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }

        container(
            column![
                header,
                h_divider(),
                scrollable(list)
                    .direction(thin_scrollbar_direction())
                    .style(thin_scrollable_style)
                    .height(Length::Fill)
                    .width(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fixed(360.0))
        .height(Length::Fill)
        .style(sidebar_style)
        .into()
    }

    fn view_communities_main_panel(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let Some(comm) = self
            .selected_community_jid
            .as_deref()
            .and_then(|sel_jid| self.communities.iter().find(|c| c.jid == sel_jid))
        else {
            return container(
                column![
                    container(icons::icon(icons::COMMUNITIES, 38.0, ACCENT_BRIGHT))
                        .width(Length::Fixed(78.0))
                        .height(Length::Fixed(78.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| avatar_circle_style(pal.bg_surface, 39.0)),
                    text("Fique por dentro das suas comunidades")
                        .size(23)
                        .color(pal.text_primary),
                    text("Organize grupos relacionados e envie avisos importantes em um só lugar.")
                        .size(13.5)
                        .color(pal.text_muted),
                    Space::new().height(8.0),
                    button(text("Nova comunidade").size(13).color(Color::BLACK))
                        .on_press(Message::OpenCreateCommunityModal)
                        .padding([9, 20])
                        .style(accent_pill_button_style),
                ]
                .spacing(12)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(chat_canvas_style)
            .into();
        };

        let comm_name = safe_display_name(&comm.name, &comm.jid);
        let mut subgroups_col = column![].spacing(8).width(Length::Fill);
        for sg in &comm.subgroups {
            let sg_name = if sg.is_announcement {
                "Avisos".to_string()
            } else {
                safe_display_name(&sg.name, &sg.jid)
            };
            let btn: Element<'_, Message> = if sg.joined {
                button(text("Abrir conversa").size(12.5).color(pal.text_primary))
                    .on_press(Message::OpenChatFromCommunity(sg.jid.clone()))
                    .padding([7, 14])
                    .style(secondary_pill_button_style)
                    .into()
            } else {
                button(text("Entrar").size(12.5).color(Color::BLACK))
                    .on_press(Message::JoinCommunitySubgroup {
                        community_jid: comm.jid.clone(),
                        subgroup_jid: sg.jid.clone(),
                    })
                    .padding([7, 16])
                    .style(accent_pill_button_style)
                    .into()
            };
            subgroups_col = subgroups_col.push(
                container(
                    row![
                        self.view_extra_avatar(&sg.jid, &sg_name, true, 42.0),
                        column![
                            text(sg_name).size(14.5).color(pal.text_primary),
                            text(format!("{} participantes", sg.participant_count))
                                .size(12)
                                .color(pal.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        btn,
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding(12)
                .width(Length::Fill)
                .style(info_section_card_style),
            );
        }

        let content = column![
            row![
                self.view_extra_avatar(&comm.jid, &comm_name, true, 64.0),
                column![
                    text(comm_name).size(22).color(pal.text_primary),
                    text(
                        comm.description
                            .as_deref()
                            .filter(|d| !d.trim().is_empty())
                            .unwrap_or("Sem descrição")
                    )
                    .size(13.5)
                    .color(pal.text_muted),
                ]
                .spacing(4),
            ]
            .spacing(16)
            .align_y(Alignment::Center),
            Space::new().height(10.0),
            text(format!("Grupos da comunidade ({})", comm.subgroups.len()))
                .size(13)
                .color(WA_GREEN),
            subgroups_col,
        ]
        .spacing(12)
        .padding(28)
        .max_width(680.0);

        container(
            scrollable(content)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(chat_canvas_style)
        .into()
    }

    fn view_create_community_modal<'a>(
        &'a self,
        modal: &'a CreateCommunityModalState,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        container(
            container(
                column![
                    row![
                        text("Nova comunidade").size(17).color(pal.text_primary),
                        Space::new().width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, pal.text_muted))
                            .on_press(Message::CloseCreateCommunityModal)
                            .padding(4)
                            .style(icon_ghost_button_style),
                    ]
                    .align_y(Alignment::Center),
                    text_input("Nome da comunidade", &modal.name)
                        .on_input(Message::CommunityNameChanged)
                        .padding([10, 12])
                        .size(13.5)
                        .style(pill_input_style)
                        .width(Length::Fill),
                    text_input("Descrição (opcional)", &modal.description)
                        .on_input(Message::CommunityDescriptionChanged)
                        .on_submit(Message::SubmitCreateCommunity)
                        .padding([10, 12])
                        .size(13.5)
                        .style(pill_input_style)
                        .width(Length::Fill),
                    row![
                        Space::new().width(Length::Fill),
                        button(text("Cancelar").size(13).color(pal.text_primary))
                            .on_press(Message::CloseCreateCommunityModal)
                            .padding([8, 16])
                            .style(secondary_pill_button_style),
                        button(text("Criar").size(13).color(Color::BLACK))
                            .on_press(Message::SubmitCreateCommunity)
                            .padding([8, 18])
                            .style(accent_pill_button_style),
                    ]
                    .spacing(10),
                ]
                .spacing(14),
            )
            .width(Length::Fixed(420.0))
            .padding(22)
            .style(modal_card_style),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_BACKDROP)),
            ..Default::default()
        })
        .into()
    }

    fn view_new_call_modal<'a>(
        &'a self,
        modal: &'a NewCallModalState,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        container(
            container(
                column![
                    row![
                        text("Iniciar ligação").size(17).color(pal.text_primary),
                        Space::new().width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, pal.text_muted))
                            .on_press(Message::CloseNewCallModal)
                            .padding(4)
                            .style(icon_ghost_button_style),
                    ]
                    .align_y(Alignment::Center),
                    text_input("Número com DDI e DDD (ex: 55119...)", &modal.phone)
                        .on_input(Message::NewCallPhoneChanged)
                        .on_submit(Message::SubmitNewCall)
                        .padding([10, 12])
                        .size(13.5)
                        .style(pill_input_style)
                        .width(Length::Fill),
                    row![
                        button(text("Voz").size(12.5).color(if !modal.is_video {
                            ACCENT_BRIGHT
                        } else {
                            pal.text_muted
                        }))
                        .on_press(Message::ToggleNewCallVideo(false))
                        .padding([6, 14])
                        .style({
                            let active = !modal.is_video;
                            move |theme, status| chip_style(theme, active, status)
                        }),
                        button(text("Vídeo").size(12.5).color(if modal.is_video {
                            ACCENT_BRIGHT
                        } else {
                            pal.text_muted
                        }))
                        .on_press(Message::ToggleNewCallVideo(true))
                        .padding([6, 14])
                        .style({
                            let active = modal.is_video;
                            move |theme, status| chip_style(theme, active, status)
                        }),
                    ]
                    .spacing(8),
                    row![
                        Space::new().width(Length::Fill),
                        button(text("Cancelar").size(13).color(pal.text_primary))
                            .on_press(Message::CloseNewCallModal)
                            .padding([8, 16])
                            .style(secondary_pill_button_style),
                        button(text("Ligar").size(13).color(Color::BLACK))
                            .on_press(Message::SubmitNewCall)
                            .padding([8, 18])
                            .style(accent_pill_button_style),
                    ]
                    .spacing(10),
                ]
                .spacing(14),
            )
            .width(Length::Fixed(400.0))
            .padding(22)
            .style(modal_card_style),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_BACKDROP)),
            ..Default::default()
        })
        .into()
    }

    fn view_incoming_call_banner<'a>(
        &'a self,
        call: &'a IncomingCallBanner,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let kind_label = if call.is_video {
            "Chamada de vídeo recebida"
        } else {
            "Ligação de voz recebida"
        };
        container(
            container(
                row![
                    container(icons::icon(
                        if call.is_video {
                            icons::VIDEO_CALL
                        } else {
                            icons::PHONE
                        },
                        18.0,
                        Color::BLACK,
                    ))
                    .width(Length::Fixed(36.0))
                    .height(Length::Fixed(36.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| avatar_circle_style(ACCENT_BRIGHT, 18.0)),
                    column![
                        text(&call.caller_name).size(14).color(pal.text_primary),
                        text(kind_label).size(12).color(pal.text_muted),
                    ]
                    .spacing(1)
                    .width(Length::Fill),
                    button(text("Conversar").size(12).color(pal.text_primary))
                        .on_press(Message::ChatFromCall(call.peer_jid.clone()))
                        .padding([6, 12])
                        .style(secondary_pill_button_style),
                    button(icons::icon(icons::CLOSE, 16.0, pal.text_muted))
                        .on_press(Message::DismissIncomingCall)
                        .padding(4)
                        .style(icon_ghost_button_style),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .width(Length::Fixed(420.0))
            .padding([10, 14])
            .style(modal_card_style),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(iced::Padding {
            top: 16.0,
            right: 20.0,
            bottom: 0.0,
            left: 0.0,
        })
        .align_x(Alignment::End)
        .align_y(Alignment::Start)
        .into()
    }

    // ---- Configurações Tab ----

    fn view_settings_sidebar(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let header = container(
            row![text("Configurações").size(20).color(pal.text_primary)]
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([12, 16]);

        let list = column![
            container(
                row![
                    self.view_own_avatar_circle(52.0),
                    column![
                        text("Minha conta").size(15.5).color(pal.text_primary),
                        text("Preferências do aplicativo")
                            .size(12.5)
                            .color(pal.text_muted),
                    ]
                    .spacing(2),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([12, 14]),
            h_divider(),
            button(
                row![
                    icons::icon(icons::LOGOUT, 18.0, DANGER),
                    text("Sair da conta").size(14).color(DANGER),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .on_press(Message::Logout)
            .padding([12, 16])
            .width(Length::Fill)
            .style(menu_item_style),
        ]
        .width(Length::Fill);

        container(column![header, list].width(Length::Fill).height(Length::Fill))
            .width(Length::Fixed(360.0))
            .height(Length::Fill)
            .style(sidebar_style)
            .into()
    }

    fn view_settings_main_panel(&self) -> Element<'_, Message> {
        let body = container(
            scrollable(self.view_settings_body())
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .max_width(640.0)
        .width(Length::Fill)
        .height(Length::Fill);

        column![
            self.view_drawer_header("Configurações", false),
            h_divider(),
            container(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .style(chat_canvas_style),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_chat_panel(&self) -> Element<'_, Message> {
        let Some(selected_jid) = &self.selected_chat else {
            return container(
                column![
                    container(icons::icon(icons::CHATS, 32.0, self.palette().text_muted))
                        .width(Length::Fixed(68.0))
                        .height(Length::Fixed(68.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(|_| container::Style {
                            background: Some(Background::Color(self.palette().bg_surface)),
                            border: Border {
                                color: self.palette().border_subtle,
                                width: 1.0,
                                radius: 34.0.into(),
                            },
                            ..Default::default()
                        }),
                    Space::new().height(6.0),
                    text("WhatsApp Rustlevin").size(24).color(self.palette().text_primary),
                    text("Selecione uma conversa à esquerda para começar.")
                        .size(13.5)
                        .color(self.palette().text_muted),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(chat_canvas_style)
            .into();
        };

        let chat_meta = self.chats.iter().find(|c| &c.jid == selected_jid);
        let chat_title = chat_meta
            .map(|c| c.name.as_str())
            .unwrap_or(selected_jid.as_str());
        let is_group = chat_meta.map(|c| c.is_group).unwrap_or(false);
        let subtitle_info = self.header_subtitle_info(selected_jid, chat_meta, is_group);

        let header_avatar = self.view_avatar(selected_jid, chat_title, is_group, 40.0, false);

        let header_text: Element<'_, Message> = if let Some((sub, is_green)) = subtitle_info {
            column![
                text(chat_title)
                    .size(15.5)
                    .color(self.palette().text_primary)
                    .wrapping(text::Wrapping::None),
                text(sub)
                    .size(11.5)
                    .color(if is_green { ACCENT_BRIGHT } else { self.palette().text_muted })
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(1)
            .width(Length::Fill)
            .into()
        } else {
            text(chat_title)
                .size(15.5)
                .color(self.palette().text_primary)
                .wrapping(text::Wrapping::None)
                .width(Length::Fill)
                .into()
        };

        let header_click_msg = if is_group {
            Message::OpenGroupInfo(selected_jid.clone())
        } else {
            Message::OpenContactProfile {
                jid: selected_jid.clone(),
                common_gid: None,
            }
        };
        let header_identity = mouse_area(
            row![
                header_avatar,
                container(header_text).width(Length::Fill).clip(true),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .interaction(iced::mouse::Interaction::Pointer)
        .on_press(header_click_msg);

        let chat_header = container(
            row![
                header_identity,
                button(
                    container(icons::icon(
                        icons::SEARCH,
                        19.0,
                        if self.show_chat_search {
                            ACCENT_BRIGHT
                        } else {
                            self.palette().text_muted
                        },
                    ))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::ToggleChatSearch)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(icon_ghost_button_style),
                button(
                    container(icons::icon(icons::MORE_VERT, 19.0, self.palette().text_muted))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::ToggleChatHeaderMenu)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(icon_ghost_button_style),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(60.0))
        .padding([0, 18])
        .align_y(Alignment::Center)
        .style(header_style);

        let mut panel_col = column![chat_header, h_divider()];

        if self.show_chat_search {
            let search_matches = self
                .messages_by_chat
                .get(selected_jid)
                .map(|msgs| in_chat_search_matches(msgs, &self.chat_search_query))
                .unwrap_or_default();
            let total_matches = search_matches.len();
            let cur_idx = if total_matches > 0 {
                self.chat_search_match_idx.min(total_matches - 1)
            } else {
                0
            };
            let mut search_row = row![
                icons::icon(icons::SEARCH, 16.0, self.palette().text_muted),
                text_input("Buscar nesta conversa...", &self.chat_search_query)
                    .id(chat_search_id())
                    .on_input(Message::ChatSearchChanged)
                    .on_submit(Message::ChatSearchNext)
                    .padding([6, 4])
                    .size(13)
                    .style(borderless_input_style)
                    .width(Length::Fill),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            if !self.chat_search_query.trim().is_empty() {
                let counter_label = if total_matches > 0 {
                    format!("{} de {}", cur_idx + 1, total_matches)
                } else {
                    "0 de 0".to_string()
                };
                search_row = search_row.push(
                    text(counter_label)
                        .size(12)
                        .color(self.palette().text_muted)
                        .wrapping(text::Wrapping::None),
                );
                let mut prev_btn = button(icons::icon(
                    icons::CHEVRON_UP,
                    16.0,
                    if total_matches > 0 {
                        self.palette().text_primary
                    } else {
                        self.palette().text_subtle
                    },
                ))
                .padding(4)
                .style(icon_ghost_button_style);
                let mut next_btn = button(icons::icon(
                    icons::CHEVRON_DOWN,
                    16.0,
                    if total_matches > 0 {
                        self.palette().text_primary
                    } else {
                        self.palette().text_subtle
                    },
                ))
                .padding(4)
                .style(icon_ghost_button_style);
                if total_matches > 0 {
                    prev_btn = prev_btn.on_press(Message::ChatSearchPrev);
                    next_btn = next_btn.on_press(Message::ChatSearchNext);
                }
                search_row = search_row.push(prev_btn).push(next_btn);
            }

            search_row = search_row.push(
                button(icons::icon(icons::CLOSE, 16.0, self.palette().text_muted))
                    .on_press(Message::ToggleChatSearch)
                    .padding(4)
                    .style(icon_ghost_button_style),
            );

            let search_bar = container(search_row)
                .width(Length::Fill)
                .padding([6, 18])
                .style(header_style);
            panel_col = panel_col.push(search_bar).push(h_divider());
        }

        if let Some(pinned_id) = chat_meta.and_then(|c| c.pinned_message_id.as_deref()) {
            let pinned_preview = self
                .messages_by_chat
                .get(selected_jid)
                .and_then(|list| list.iter().find(|m| m.id == pinned_id))
                .map(|m| {
                    let body = if m.body.trim().is_empty() {
                        m.media
                            .as_ref()
                            .map(|mi| mi.kind.label_pt().to_string())
                            .unwrap_or_else(|| "Mensagem".to_string())
                    } else {
                        m.body.clone()
                    };
                    truncate_chars(&collapse_preview_whitespace(&body), 76)
                })
                .unwrap_or_else(|| "Mensagem fixada".to_string());
            let pal = self.palette();
            let jump_id = pinned_id.to_string();
            let pinned_bar = container(
                row![
                    mouse_area(
                        row![
                            icons::icon(icons::PIN, 15.0, WA_GREEN),
                            column![
                                text("Mensagem fixada").size(11).color(WA_GREEN),
                                text(pinned_preview).size(12.5).color(pal.text_primary),
                            ]
                            .spacing(1)
                            .width(Length::Fill),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center)
                        .width(Length::Fill),
                    )
                    .interaction(iced::mouse::Interaction::Pointer)
                    .on_press(Message::JumpToMessage(jump_id)),
                    button(icons::icon(icons::CLOSE, 15.0, pal.text_muted))
                        .on_press(Message::UnpinCurrentMessage)
                        .padding(4)
                        .style(icon_ghost_button_style),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([6, 18])
            .style(reply_bar_style);
            panel_col = panel_col.push(pinned_bar).push(h_divider());
        }

        let all_messages = self
            .messages_by_chat
            .get(selected_jid)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let search_needle = self.chat_search_query.trim().to_lowercase();
        let filtered_messages: Vec<&ChatMessage> = all_messages
            .iter()
            .filter(|m| {
                search_needle.is_empty()
                    || (!m.is_deleted && m.body.to_lowercase().contains(&search_needle))
                    || m.sender_name.to_lowercase().contains(&search_needle)
            })
            .collect();

        let now_date = Local::now().date_naive();
        let mut msg_col = column![].spacing(0).padding([12, 22]).width(Length::Fill);

        if search_needle.is_empty() {
            let fetching_older = self.loading_older_history.contains(selected_jid);
            let history_label = if fetching_older {
                "Buscando mensagens..."
            } else {
                "Carregar mensagens anteriores"
            };
            let mut history_btn = button(
                row![
                    icons::icon(icons::HISTORY, 14.0, if fetching_older { self.palette().text_subtle } else { self.palette().text_muted }),
                    text(history_label)
                        .size(11.5)
                        .color(if fetching_older { self.palette().text_subtle } else { self.palette().text_muted }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 14])
            .style(history_pill_button_style);
            if !fetching_older {
                history_btn = history_btn.on_press(Message::FetchOlderHistory);
            }
            msg_col = msg_col.push(
                container(history_btn)
                    .width(Length::Fill)
                    .padding([2, 0])
                    .align_x(Alignment::Center),
            );
        }

        if filtered_messages.is_empty() {
            let empty_text = if search_needle.is_empty() {
                "Nenhuma mensagem nesta conversa ainda."
            } else {
                "Nenhuma mensagem encontrada para essa busca."
            };
            msg_col = msg_col.push(
                container(text(empty_text).size(13).color(self.palette().text_muted))
                    .padding(24)
                    .align_x(Alignment::Center)
                    .width(Length::Fill),
            );
        } else {
            let mut last_date: Option<NaiveDate> = None;
            let mut last_sender: Option<(&str, bool)> = None;
            let display_items = group_messages_for_display(&filtered_messages);

            for item in display_items {
                let first_msg = match &item {
                    MessageDisplayItem::Single(m) => *m,
                    MessageDisplayItem::Album(list) => list[0],
                };
                let mut date_changed = false;
                if let Some(dt) = Local.timestamp_opt(first_msg.timestamp, 0).single() {
                    let msg_date = dt.date_naive();
                    if last_date != Some(msg_date) {
                        last_date = Some(msg_date);
                        last_sender = None;
                        date_changed = true;
                        let label = format_date_separator(first_msg.timestamp, now_date);
                        if !label.is_empty() {
                            msg_col = msg_col.push(
                                container(
                                    container(text(label).size(11.5).color(self.palette().text_muted))
                                        .padding([4, 12])
                                        .style(date_pill_style),
                                )
                                .width(Length::Fill)
                                .padding([10, 0])
                                .align_x(Alignment::Center),
                            );
                        }
                    }
                }

                let is_first_in_group =
                    last_sender != Some((first_msg.sender.as_str(), first_msg.from_me));
                let show_sender_header = is_group && !first_msg.from_me && is_first_in_group;

                if !date_changed {
                    let gap = if is_first_in_group { 8.0 } else { 2.0 };
                    msg_col = msg_col.push(Space::new().height(gap));
                }

                last_sender = Some((first_msg.sender.as_str(), first_msg.from_me));

                match item {
                    MessageDisplayItem::Single(msg) => {
                        msg_col = msg_col.push(self.view_message_item(
                            msg,
                            is_group,
                            show_sender_header,
                            is_first_in_group,
                        ));
                    }
                    MessageDisplayItem::Album(album_msgs) => {
                        msg_col = msg_col.push(self.view_photo_album_item(
                            album_msgs,
                            is_group,
                            show_sender_header,
                            is_first_in_group,
                        ));
                    }
                }
            }
        }

        let scroll_area = scrollable(msg_col)
            .id(chat_scroll_id())
            .direction(thin_scrollbar_direction())
            .anchor_bottom()
            .on_scroll(Message::ChatScrolled)
            .style(thin_scrollable_style)
            .height(Length::Fill)
            .width(Length::Fill);

        let wallpaper_enabled = self.settings.wallpaper_enabled;
        let mut chat_stack = Stack::new().width(Length::Fill).height(Length::Fill);
        if wallpaper_enabled {
            chat_stack = chat_stack.push(self.view_static_wallpaper());
        }
        chat_stack = chat_stack.push(scroll_area);

        if self.chat_scrolled_up {
            let mut fab_stack = Stack::new()
                .width(Length::Fixed(42.0))
                .height(Length::Fixed(42.0))
                .push(
                    button(
                        container(icons::icon(icons::ARROW_DOWN, 20.0, self.palette().text_primary))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .on_press(Message::ScrollChatToBottom)
                    .width(Length::Fixed(40.0))
                    .height(Length::Fixed(40.0))
                    .padding(0)
                    .style(move |theme, status| {
                        let pal = palette_for(theme);
                        let bg = match status {
                            button::Status::Hovered | button::Status::Pressed => pal.bg_chat_active,
                            _ => pal.bg_surface,
                        };
                        button::Style {
                            background: Some(Background::Color(bg)),
                            border: Border {
                                color: pal.border_subtle,
                                width: 1.0,
                                radius: 20.0.into(),
                            },
                            shadow: Shadow {
                                color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                                offset: Vector::new(0.0, 3.0),
                                blur_radius: 10.0,
                            },
                            ..Default::default()
                        }
                    }),
                );
            if self.unread_below_count > 0 {
                let badge = container(
                    text(self.unread_below_count.to_string())
                        .size(10)
                        .color(Color::BLACK),
                )
                .height(Length::Fixed(18.0))
                .padding([0, 5])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(unread_badge_style);
                fab_stack = fab_stack.push(
                    container(badge)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::End)
                        .align_y(Alignment::Start),
                );
            }
            chat_stack = chat_stack.push(
                container(fab_stack)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(iced::Padding {
                        top: 0.0,
                        right: 22.0,
                        bottom: 14.0,
                        left: 0.0,
                    })
                    .align_x(Alignment::End)
                    .align_y(Alignment::End),
            );
        }

        panel_col = panel_col.push(
            container(chat_stack)
                .width(Length::Fill)
                .height(Length::Fill)
                .clip(true)
                .style(chat_canvas_style),
        );

        if self.selection_mode {
            panel_col = panel_col.push(h_divider()).push(self.view_selection_bar());
        } else {
            if let Some(reply) = &self.replying_to {
                let reply_bar = container(
                    row![
                        container(Space::new().width(3.0).height(34.0)).style(|_| {
                            container::Style {
                                background: Some(Background::Color(ACCENT)),
                                border: Border {
                                    radius: 2.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }
                        }),
                        column![
                            text(&reply.sender_name).size(12).color(ACCENT_BRIGHT),
                            text(truncate_chars(&reply.body, 80))
                                .size(12)
                                .color(self.palette().text_muted),
                        ]
                        .spacing(1)
                        .width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, self.palette().text_muted))
                            .on_press(Message::CancelReply)
                            .padding(4)
                            .style(icon_ghost_button_style),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([8, 20])
                .style(reply_bar_style);
                panel_col = panel_col.push(h_divider()).push(reply_bar);
            }

            if let Some((_, original_body)) = &self.editing_target {
                let edit_bar = container(
                    row![
                        container(Space::new().width(3.0).height(34.0)).style(|_| {
                            container::Style {
                                background: Some(Background::Color(WA_GREEN)),
                                border: Border {
                                    radius: 2.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }
                        }),
                        icons::icon(icons::EDIT, 16.0, ACCENT_BRIGHT),
                        column![
                            text("Editando mensagem").size(12).color(ACCENT_BRIGHT),
                            text(truncate_chars(original_body, 80))
                                .size(12)
                                .color(self.palette().text_muted),
                        ]
                        .spacing(1)
                        .width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, self.palette().text_muted))
                            .on_press(Message::CancelEdit)
                            .padding(4)
                            .style(icon_ghost_button_style),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([8, 20])
                .style(reply_bar_style);
                panel_col = panel_col.push(h_divider()).push(edit_bar);
            }

            if is_group
                && let Some((_, ref q)) = self.mention_query
            {
                let candidates = filter_mention_candidates(&self.group_mention_participants, q);
                if !candidates.is_empty() {
                    let pal = self.palette();
                    let mut mcol = column![
                        row![
                            text("Mencionar membro").size(11).color(pal.text_muted).width(Length::Fill),
                            button(icons::icon(icons::CLOSE, 13.0, pal.text_muted))
                                .on_press(Message::DismissMentionPopup)
                                .padding(2)
                                .style(icon_ghost_button_style),
                        ]
                        .align_y(Alignment::Center),
                    ]
                    .spacing(2)
                    .padding([6, 8]);
                    for (pjid, pname) in candidates {
                        let av = self.view_avatar(&pjid, &pname, false, 26.0, true);
                        mcol = mcol.push(
                            button(
                                row![
                                    av,
                                    text(pname.clone()).size(13).color(pal.text_primary),
                                ]
                                .spacing(8)
                                .align_y(Alignment::Center)
                                .width(Length::Fill),
                            )
                            .on_press(Message::InsertMention {
                                display_name: pname,
                            })
                            .padding([5, 8])
                            .width(Length::Fill)
                            .style(menu_item_style),
                        );
                    }
                    let popup = container(mcol)
                        .width(Length::Fill)
                        .style(menu_card_style);
                    panel_col = panel_col.push(
                        container(popup)
                            .padding([0, 16])
                            .width(Length::Fill)
                            .style(chat_canvas_style),
                    );
                }
            }

            let composer_widget: Element<'_, Message> = if let Some(ref rec) = self.voice_recorder {
                self.view_recording_bar(rec)
            } else {
                let pal = self.palette();
                let show_mic = self.draft.trim().is_empty() && self.editing_target.is_none();
                let action_btn = if show_mic {
                    button(
                        container(icons::icon(icons::MIC, 18.0, Color::BLACK))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .on_press(Message::StartVoiceRecording)
                    .width(Length::Fixed(36.0))
                    .height(Length::Fixed(36.0))
                    .padding(0)
                    .style(|_, status| accent_circle_button_style(18.0, status))
                } else {
                    button(
                        container(icons::icon(icons::SEND, 17.0, Color::BLACK))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .on_press(Message::SendMessage)
                    .width(Length::Fixed(36.0))
                    .height(Length::Fixed(36.0))
                    .padding(0)
                    .style(|_, status| accent_circle_button_style(18.0, status))
                };

                let line_count = self.draft_editor.line_count().clamp(1, 5);
                let editor_height = (line_count as f32 * 21.0 + 14.0).clamp(36.0, 118.0);
                let editor = text_editor(&self.draft_editor)
                    .placeholder("Digite uma mensagem")
                    .on_action(Message::DraftEditorAction)
                    .key_binding(|key_press| match &key_press.key {
                        keyboard::Key::Named(Named::Enter) => {
                            if key_press.modifiers.shift() {
                                Some(text_editor::Binding::Enter)
                            } else {
                                Some(text_editor::Binding::Custom(Message::SendMessage))
                            }
                        }
                        _ => text_editor::Binding::from_key_press(key_press),
                    })
                    .size(14)
                    .padding([8, 6])
                    .height(Length::Fixed(editor_height))
                    .style(borderless_editor_style);

                container(
                    row![
                        button(
                            container(icons::icon(
                                icons::SMILE,
                                20.0,
                                if self.picker_open {
                                    ACCENT_BRIGHT
                                } else {
                                    pal.text_muted
                                },
                            ))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::TogglePickerTray)
                        .width(Length::Fixed(34.0))
                        .height(Length::Fixed(34.0))
                        .padding(0)
                        .style(icon_ghost_button_style),
                        button(
                            container(icons::icon(
                                icons::ATTACH,
                                19.0,
                                if self.attach_menu_open {
                                    ACCENT_BRIGHT
                                } else {
                                    pal.text_muted
                                },
                            ))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::ToggleAttachMenu)
                        .width(Length::Fixed(34.0))
                        .height(Length::Fixed(34.0))
                        .padding(0)
                        .style(icon_ghost_button_style),
                        editor,
                        action_btn,
                    ]
                    .spacing(6)
                    .align_y(Alignment::End),
                )
                .padding([4, 6])
                .width(Length::Fill)
                .style(composer_pill_style)
                .into()
            };

            panel_col = panel_col.push(
                container(composer_widget)
                    .width(Length::Fill)
                    .padding([10, 16])
                    .style(chat_canvas_style),
            );
        }

        panel_col
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_message_item<'a>(
        &'a self,
        msg: &'a ChatMessage,
        is_group: bool,
        show_sender_header: bool,
        is_first_in_group: bool,
    ) -> Element<'a, Message> {
        let time_str = format_clock_time(msg.timestamp);
        let is_selected = self.selected_messages.contains(&msg.id);
        let menu_open = self.open_message_menu.as_deref() == Some(msg.id.as_str());

        let mut bubble_inner = column![].spacing(3);

        if show_sender_header {
            let name_color = sender_name_color(&msg.sender);
            let clickable_name = mouse_area(text(&msg.sender_name).size(12).color(name_color))
                .interaction(iced::mouse::Interaction::Pointer)
                .on_press(Message::OpenContactProfile {
                    jid: msg.sender.clone(),
                    common_gid: Some(msg.chat_jid.clone()),
                });
            bubble_inner = bubble_inner.push(clickable_name);
        }

        if msg.is_forwarded && !msg.is_deleted {
            let fwd_color = if msg.from_me {
                Color::from_rgba(0.945, 0.949, 0.953, 0.62)
            } else {
                self.palette().text_muted
            };
            bubble_inner = bubble_inner.push(
                row![
                    icons::icon(icons::FORWARD, 13.0, fwd_color),
                    text("Encaminhada").size(11).color(fwd_color),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            );
        }

        if let Some(qbody) = &msg.quoted_body
            && !msg.is_deleted
        {
            let qsender = sanitize_quoted_sender(msg.quoted_sender.as_deref());
            let from_me = msg.from_me;
            let stripe_color = if from_me {
                ACCENT_BRIGHT
            } else {
                sender_name_color(&qsender)
            };
            let pal = self.palette();
            let quote_box = container(
                row![
                    container(Space::new().width(3.0).height(Length::Fixed(32.0))).style(
                        move |_| {
                            container::Style {
                                background: Some(Background::Color(stripe_color)),
                                border: Border {
                                    radius: 2.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }
                        },
                    ),
                    column![
                        text(qsender).size(11.5).color(stripe_color),
                        text(truncate_chars(qbody, 72))
                            .size(12)
                            .color(pal.text_muted),
                    ]
                    .spacing(1)
                    .padding([4, 8]),
                ]
                .align_y(Alignment::Center),
            )
            .style(move |theme| {
                let p = palette_for(theme);
                container::Style {
                    background: Some(Background::Color(if from_me {
                        p.bg_quote_out
                    } else {
                        p.bg_quote_in
                    })),
                    border: Border {
                        radius: 6.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            });
            if let Some(ref qid) = msg.quoted_id {
                bubble_inner = bubble_inner.push(
                    mouse_area(quote_box)
                        .interaction(iced::mouse::Interaction::Pointer)
                        .on_press(Message::JumpToMessage(qid.clone())),
                );
            } else {
                bubble_inner = bubble_inner.push(quote_box);
            }
        }

        let pal = self.palette();
        let mut meta_inline = row![].spacing(3).align_y(Alignment::Center);
        let meta_color = if msg.from_me && !pal.is_light {
            Color::from_rgba(0.945, 0.949, 0.953, 0.62)
        } else {
            pal.text_muted
        };
        if msg.is_starred && !msg.is_deleted {
            meta_inline = meta_inline.push(icons::icon(icons::STAR_FILLED, 11.0, STAR_GOLD));
        }
        if msg.is_pinned && !msg.is_deleted {
            meta_inline = meta_inline.push(icons::icon(icons::PIN, 11.0, WA_GREEN));
        }
        if msg.is_view_once && !msg.is_deleted {
            meta_inline = meta_inline.push(
                container(text("1").size(9.5).color(WA_GREEN))
                    .width(Length::Fixed(16.0))
                    .height(Length::Fixed(16.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        border: Border {
                            color: WA_GREEN,
                            width: 1.2,
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    }),
            );
        }
        if msg.is_edited && !msg.is_deleted {
            meta_inline = meta_inline.push(
                text("Editada")
                    .size(10.0)
                    .font(Font {
                        style: font::Style::Italic,
                        ..Font::DEFAULT
                    })
                    .wrapping(text::Wrapping::None)
                    .color(meta_color),
            );
        }
        if !time_str.is_empty() {
            meta_inline = meta_inline.push(
                text(time_str)
                    .size(10.5)
                    .wrapping(text::Wrapping::None)
                    .color(meta_color),
            );
        }
        if msg.from_me && !msg.is_deleted {
            let muted_tick = Color::from_rgba(0.945, 0.949, 0.953, 0.65);
            let tick_btn = button(
                container(receipt_tick_icon(msg.status, 15.0, muted_tick))
                    .padding([1, 2])
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .on_press(Message::OpenMessageInfo(msg.id.clone()))
            .padding(0)
            .style(tick_button_style);
            meta_inline = meta_inline.push(tick_btn);
        }

        let bubble_max_width = if self.right_panel.is_some() {
            320.0
        } else {
            480.0
        };
        let is_sticker_msg = !msg.is_deleted
            && matches!(
                msg.media.as_ref().map(|m| m.kind),
                Some(ChatMediaKind::Sticker)
            );
        let is_visual_media = !msg.is_deleted
            && matches!(
                msg.media.as_ref().map(|m| m.kind),
                Some(ChatMediaKind::Image | ChatMediaKind::Video)
            );
        let is_audio_msg = !msg.is_deleted
            && matches!(
                msg.media.as_ref().map(|m| m.kind),
                Some(ChatMediaKind::Audio)
            );
        let is_document_msg = !msg.is_deleted
            && matches!(
                msg.media.as_ref().map(|m| m.kind),
                Some(ChatMediaKind::Document)
            );

        let body_widget: Element<'a, Message> = if msg.is_deleted {
            let deleted_label = if msg.from_me {
                "Você apagou esta mensagem"
            } else {
                "Esta mensagem foi apagada"
            };
            row![
                text(deleted_label)
                    .size(scaled_font_size(13.0, self.settings.font_scale))
                    .color(pal.text_muted),
                meta_inline,
            ]
            .spacing(10)
            .align_y(Alignment::End)
            .into()
        } else if let Some(ref poll) = msg.poll {
            self.view_poll_card(msg, poll, meta_inline, bubble_max_width - 20.0)
        } else if let Some(ref contact) = msg.contact_card {
            self.view_contact_card(contact, meta_inline, bubble_max_width - 20.0)
        } else if let Some(ref loc) = msg.location {
            self.view_location_card(loc, meta_inline, bubble_max_width - 20.0)
        } else if let Some(media) = msg.media.as_ref()
            && is_sticker_msg
        {
            self.view_sticker_content(msg, media, meta_inline)
        } else if let Some(media) = msg.media.as_ref()
            && is_visual_media
        {
            self.view_visual_media_content(msg, media, meta_inline, bubble_max_width - 14.0)
        } else if let Some(media) = msg.media.as_ref()
            && is_audio_msg
        {
            self.view_audio_content(msg, media, meta_inline)
        } else if let Some(media) = msg.media.as_ref()
            && is_document_msg
        {
            self.view_document_content(msg, media, meta_inline, bubble_max_width - 20.0)
        } else {
            let rich = self.view_formatted_message_text(&msg.body);
            let mut text_col = column![].spacing(4);
            if let Some(url) = formatting::extract_first_url(&msg.body)
                && let Some(preview) = self.link_previews.get(&url)
            {
                text_col = text_col.push(self.view_link_preview_card(preview, bubble_max_width - 20.0));
            }
            text_col = text_col.push(
                row![rich, meta_inline]
                    .spacing(10)
                    .align_y(Alignment::End),
            );
            text_col.into()
        };
        bubble_inner = bubble_inner.push(body_widget);

        let from_me = msg.from_me;
        let is_highlighted = self.highlighted_message_id.as_deref() == Some(msg.id.as_str());
        let bubble_card: Element<'a, Message> = if is_sticker_msg {
            container(bubble_inner)
                .padding([2, 4])
                .max_width(bubble_max_width)
                .into()
        } else if is_visual_media {
            container(bubble_inner)
                .padding([5, 5])
                .max_width(bubble_max_width)
                .style(move |theme| bubble_style_themed(theme, from_me, is_first_in_group, is_highlighted))
                .into()
        } else {
            container(bubble_inner)
                .padding([6, 10])
                .max_width(bubble_max_width)
                .style(move |theme| bubble_style_themed(theme, from_me, is_first_in_group, is_highlighted))
                .into()
        };

        let bubble: Element<'a, Message> = if !msg.is_deleted && !msg.reactions.is_empty() {
            column![
                bubble_card,
                self.view_reaction_pills(msg),
            ]
            .spacing(3)
            .align_x(if from_me {
                Alignment::End
            } else {
                Alignment::Start
            })
            .into()
        } else {
            bubble_card
        };
        let bubble: Element<'a, Message> = if self.selection_mode {
            bubble
        } else {
            mouse_area(bubble)
                .on_right_press(Message::ToggleMessageMenu(msg.id.clone()))
                .into()
        };

        let menu_btn = button(
            container(icons::icon(
                icons::MORE_VERT,
                15.0,
                if menu_open {
                    self.palette().text_primary
                } else {
                    Color::from_rgba(0.557, 0.576, 0.588, 0.35)
                },
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .on_press(Message::ToggleMessageMenu(msg.id.clone()))
        .width(Length::Fixed(24.0))
        .height(Length::Fixed(24.0))
        .padding(0)
        .style(move |theme, status| message_more_button_style(theme, menu_open, status));

        let mut main_row = row![].spacing(6).align_y(Alignment::Center).width(Length::Fill);

        if self.selection_mode {
            let checkbox = container(if is_selected {
                Element::from(icons::icon(icons::CHECK, 14.0, Color::BLACK))
            } else {
                Element::from(Space::new().width(14.0).height(14.0))
            })
            .width(Length::Fixed(22.0))
            .height(Length::Fixed(22.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |theme| checkbox_style(theme, is_selected));
            main_row = main_row.push(checkbox);
        }

        if msg.from_me {
            main_row = main_row.push(Space::new().width(Length::Fill));
            if !self.selection_mode {
                main_row = main_row.push(menu_btn);
            }
            main_row = main_row.push(bubble);
        } else {
            if is_group {
                if show_sender_header {
                    let av = self.view_avatar(&msg.sender, &msg.sender_name, false, 28.0, true);
                    let clickable_av = mouse_area(av)
                        .interaction(iced::mouse::Interaction::Pointer)
                        .on_press(Message::OpenContactProfile {
                            jid: msg.sender.clone(),
                            common_gid: Some(msg.chat_jid.clone()),
                        });
                    main_row = main_row.push(
                        container(clickable_av)
                            .width(Length::Fixed(28.0))
                            .align_y(Alignment::Start),
                    );
                } else {
                    main_row = main_row.push(Space::new().width(28.0));
                }
            }
            main_row = main_row.push(bubble);
            if !self.selection_mode {
                main_row = main_row.push(menu_btn);
            }
            main_row = main_row.push(Space::new().width(Length::Fill));
        }

        let row_element: Element<'a, Message> = if self.selection_mode {
            mouse_area(
                container(main_row)
                    .padding([2, 6])
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: if is_selected {
                            Some(Background::Color(Color::from_rgba(0.129, 0.753, 0.388, 0.12)))
                        } else {
                            None
                        },
                        border: Border {
                            radius: 8.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
            )
            .on_press(Message::ToggleMessageSelected(msg.id.clone()))
            .into()
        } else {
            main_row.into()
        };

        row_element
    }

    fn view_message_context_overlay<'a>(&'a self, msg_id: &'a str) -> Element<'a, Message> {
        let Some(msg) = self.find_message_in_selected(msg_id) else {
            return Space::new().width(0).height(0).into();
        };
        let card = self.view_inline_message_menu(msg);
        let right_offset = if self.right_panel.is_some() {
            RIGHT_PANEL_WIDTH + 28.0
        } else {
            28.0
        };

        if msg.from_me {
            container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(iced::Padding {
                    top: 0.0,
                    right: right_offset,
                    bottom: 0.0,
                    left: 0.0,
                })
                .align_x(Alignment::End)
                .align_y(Alignment::Center)
                .into()
        } else {
            container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(iced::Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 444.0,
                })
                .align_x(Alignment::Start)
                .align_y(Alignment::Center)
                .into()
        }
    }

    fn view_inline_message_menu<'a>(&self, msg: &'a ChatMessage) -> Element<'a, Message> {
        let mut items = column![].spacing(2).padding(6);

        if !msg.is_deleted {
            items = items.push(self.view_quick_reaction_bar(msg));
            items = items.push(container(h_divider()).padding([3, 6]));
        }

        if msg.from_me && !msg.is_deleted {
            items = items.push(menu_action_item(
                icons::INFO,
                "Dados da mensagem",
                self.palette().text_primary,
                Message::OpenMessageInfo(msg.id.clone()),
            ));
        }

        if !msg.is_deleted {
            items = items.push(menu_action_item(
                icons::REPLY,
                "Responder",
                self.palette().text_primary,
                Message::StartReply(msg.id.clone()),
            ));
            if can_edit_message(msg, Utc::now().timestamp()) {
                items = items.push(menu_action_item(
                    icons::EDIT,
                    "Editar",
                    self.palette().text_primary,
                    Message::StartEdit(msg.id.clone()),
                ));
            }
            let copy_payload = if let Some(ref media) = msg.media {
                media
                    .caption
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            } else if !msg.body.trim().is_empty() {
                Some(msg.body.clone())
            } else {
                None
            };
            if let Some(payload) = copy_payload {
                items = items.push(menu_action_item(
                    icons::COPY,
                    "Copiar",
                    self.palette().text_primary,
                    Message::CopyText(payload),
                ));
            }
            items = items.push(menu_action_item(
                icons::FORWARD,
                "Encaminhar",
                self.palette().text_primary,
                Message::OpenForwardForMessage(msg.id.clone()),
            ));
            items = items.push(menu_action_item(
                if msg.is_starred {
                    icons::STAR
                } else {
                    icons::STAR_FILLED
                },
                if msg.is_starred {
                    "Desfavoritar"
                } else {
                    "Favoritar"
                },
                STAR_GOLD,
                Message::ToggleStarMessage(msg.id.clone()),
            ));
            items = items.push(menu_action_item(
                icons::PIN,
                if msg.is_pinned { "Desafixar" } else { "Fixar" },
                self.palette().text_primary,
                Message::TogglePinMessage(msg.id.clone()),
            ));
        }

        items = items.push(menu_action_item(
            icons::SELECT,
            "Selecionar",
            self.palette().text_primary,
            Message::EnterSelectionMode(Some(msg.id.clone())),
        ));

        items = items.push(container(h_divider()).padding([3, 6]));

        items = items.push(menu_action_item(
            icons::TRASH,
            "Apagar",
            DANGER,
            Message::OpenDeleteForMessage(msg.id.clone()),
        ));

        container(items).width(Length::Fixed(252.0)).style(menu_card_style).into()
    }

    fn view_selection_bar(&self) -> Element<'_, Message> {
        let count = self.selected_messages.len();
        let label = match count {
            0 => "Nenhuma selecionada".to_string(),
            1 => "1 selecionada".to_string(),
            n => format!("{n} selecionadas"),
        };
        let has_any = count > 0;
        let has_forwardable = self
            .selected_messages_ordered()
            .iter()
            .any(|m| !m.is_deleted);

        let mut forward_btn = button(
            row![
                icons::icon(icons::FORWARD, 16.0, if has_forwardable { Color::BLACK } else { self.palette().text_subtle }),
                text("Encaminhar").size(13).color(if has_forwardable { Color::BLACK } else { self.palette().text_subtle }),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([8, 16])
        .style(if has_forwardable {
            accent_pill_button_style
        } else {
            disabled_pill_button_style
        });
        if has_forwardable {
            forward_btn = forward_btn.on_press(Message::OpenForwardForSelected);
        }

        let mut delete_btn = button(
            row![
                icons::icon(icons::TRASH, 16.0, if has_any { DANGER } else { self.palette().text_subtle }),
                text("Apagar").size(13).color(if has_any { DANGER } else { self.palette().text_subtle }),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([8, 16])
        .style(move |theme, status| danger_outline_button_style(theme, has_any, status));
        if has_any {
            delete_btn = delete_btn.on_press(Message::OpenDeleteForSelected);
        }

        container(
            row![
                button(icons::icon(icons::CLOSE, 18.0, self.palette().text_muted))
                    .on_press(Message::ExitSelectionMode)
                    .padding(6)
                    .style(icon_ghost_button_style),
                text(label).size(14).color(self.palette().text_primary),
                Space::new().width(Length::Fill),
                forward_btn,
                delete_btn,
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([10, 20])
        .style(header_style)
        .into()
    }

    fn view_sidebar_dropdown(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let (sound_icon, sound_label) = if self.settings.sound_enabled {
            (icons::BELL_OFF, "Silenciar sons")
        } else {
            (icons::BELL, "Ativar sons")
        };
        let menu = container(
            column![
                menu_action_item(
                    icons::STAR_FILLED,
                    "Mensagens favoritas",
                    STAR_GOLD,
                    Message::OpenStarredMessagesDrawer,
                ),
                menu_action_item(
                    icons::SETTINGS,
                    "Configurações",
                    pal.text_primary,
                    Message::OpenSettingsPanel,
                ),
                menu_action_item(
                    sound_icon,
                    sound_label,
                    pal.text_primary,
                    Message::ToggleNotificationSound,
                ),
                menu_action_item(icons::REFRESH, "Reconectar", pal.text_primary, Message::Reconnect),
                menu_action_item(icons::LOGOUT, "Sair da conta", DANGER, Message::Logout),
            ]
            .spacing(2)
            .padding(6),
        )
        .width(Length::Fixed(218.0))
        .style(menu_card_style);

        container(menu)
            .padding(iced::Padding {
                top: 52.0,
                left: 173.0,
                right: 0.0,
                bottom: 0.0,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_chat_header_dropdown(&self) -> Element<'_, Message> {
        let mut items = column![].spacing(2).padding(6);
        if let Some(selected_jid) = &self.selected_chat {
            let is_group = self
                .chats
                .iter()
                .find(|c| &c.jid == selected_jid)
                .map(|c| c.is_group)
                .unwrap_or(false);
            if is_group {
                items = items.push(menu_action_item(
                    icons::INFO,
                    "Dados do grupo",
                    self.palette().text_primary,
                    Message::OpenGroupInfo(selected_jid.clone()),
                ));
            } else {
                items = items.push(menu_action_item(
                    icons::INFO,
                    "Dados do contato",
                    self.palette().text_primary,
                    Message::OpenContactProfile {
                        jid: selected_jid.clone(),
                        common_gid: None,
                    },
                ));
            }
        }
        items = items.push(menu_action_item(
            icons::SELECT,
            "Selecionar mensagens",
            self.palette().text_primary,
            Message::EnterSelectionMode(None),
        ));
        items = items.push(menu_action_item(
            icons::CLOSE,
            "Fechar conversa",
            self.palette().text_primary,
            Message::CloseChat,
        ));
        let menu = container(items)
            .width(Length::Fixed(215.0))
            .style(menu_card_style);

        let right_pad = if self.right_panel.is_some() {
            RIGHT_PANEL_WIDTH + 18.0
        } else {
            18.0
        };

        container(menu)
            .padding(iced::Padding {
                top: 56.0,
                right: right_pad,
                left: 0.0,
                bottom: 0.0,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .into()
    }

    fn view_right_panel<'a>(&'a self, panel: &'a RightPanel) -> Element<'a, Message> {
        let content: Element<'a, Message> = match panel {
            RightPanel::MessageInfo(info) => self.view_message_info_panel(info),
            RightPanel::ContactProfile {
                data,
                common_gid,
                tab,
                loading,
            } => self.view_contact_profile_panel(data, common_gid.as_deref(), *tab, *loading),
            RightPanel::GroupInfo { data, tab, loading } => {
                self.view_group_info_panel(data, *tab, *loading)
            }
            RightPanel::StarredMessages { items } => self.view_starred_messages_panel(items),
            RightPanel::MyProfile => self.view_my_profile_panel(),
            RightPanel::Settings => self.view_settings_panel(),
        };

        container(content)
            .width(Length::Fixed(RIGHT_PANEL_WIDTH))
            .height(Length::Fill)
            .style(sidebar_style)
            .into()
    }

    fn view_drawer_header<'a>(&self, title: &'a str, show_back: bool) -> Element<'a, Message> {
        let mut r = row![].spacing(10).align_y(Alignment::Center);
        if show_back {
            r = r.push(
                button(
                    container(icons::icon(icons::BACK, 19.0, self.palette().text_primary))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::BackRightPanel)
                .width(Length::Fixed(32.0))
                .height(Length::Fixed(32.0))
                .padding(0)
                .style(icon_ghost_button_style),
            );
        }
        r = r
            .push(text(title).size(15.5).color(self.palette().text_primary).width(Length::Fill))
            .push(
                button(
                    container(icons::icon(icons::CLOSE, 18.0, self.palette().text_muted))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::CloseRightPanel)
                .width(Length::Fixed(32.0))
                .height(Length::Fixed(32.0))
                .padding(0)
                .style(icon_ghost_button_style),
            );

        container(r)
            .width(Length::Fill)
            .height(Length::Fixed(60.0))
            .padding([0, 14])
            .align_y(Alignment::Center)
            .style(header_style)
            .into()
    }

    fn view_message_info_panel<'a>(&'a self, info: &'a MessageInfoState) -> Element<'a, Message> {
        let now_date = Local::now().date_naive();
        let msg_opt = self
            .messages_by_chat
            .get(&info.chat_jid)
            .and_then(|v| v.iter().find(|m| m.id == info.message_id));
        let is_group = info.chat_jid.ends_with("@g.us");

        let mut body_col = column![].spacing(12).padding([14, 14]).width(Length::Fill);

        let read_entries: Vec<&MessageReceiptEntry> = info
            .receipts
            .iter()
            .filter(|r| r.read_at.is_some() || r.played_at.is_some())
            .collect();
        let delivered_entries: Vec<&MessageReceiptEntry> = if is_group {
            info.receipts
                .iter()
                .filter(|r| r.delivered_at.is_some() && r.read_at.is_none() && r.played_at.is_none())
                .collect()
        } else {
            info.receipts
                .iter()
                .filter(|r| r.delivered_at.is_some())
                .collect()
        };

        if let Some(msg) = msg_opt {
            let preview_card = container(
                column![
                    text(if msg.body.is_empty() {
                        "Mensagem apagada"
                    } else {
                        msg.body.as_str()
                    })
                    .size(13.5)
                    .color(self.palette().text_primary),
                    row![
                        Space::new().width(Length::Fill),
                        text(format_clock_time(msg.timestamp))
                            .size(10.5)
                            .color(Color::from_rgba(0.945, 0.949, 0.953, 0.65)),
                        receipt_tick_icon(
                            msg.status,
                            14.0,
                            Color::from_rgba(0.945, 0.949, 0.953, 0.65),
                        ),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                ]
                .spacing(6),
            )
            .width(Length::Fill)
            .padding([10, 12])
            .style(|theme| bubble_style(theme, true, true));

            let status_label = if is_group
                && !msg.status.is_read_or_played()
                && !read_entries.is_empty()
            {
                format!("Status: Entregue (lida por {})", read_entries.len())
            } else {
                format!("Status: {}", msg.status.label_pt())
            };

            let status_row = container(
                row![
                    receipt_tick_icon(msg.status, 17.0, self.palette().text_muted),
                    text(status_label)
                        .size(12.5)
                        .color(if msg.status.is_read_or_played() {
                            RECEIPT_BLUE
                        } else {
                            self.palette().text_muted
                        }),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([8, 12])
            .style(info_section_card_style);

            body_col = body_col.push(preview_card).push(status_row);
        }

        // Seção Visualizada por
        let mut read_col = column![
            row![
                icons::icon(icons::DOUBLE_CHECK, 16.0, RECEIPT_BLUE),
                text(format!("Visualizada por ({})", read_entries.len()))
                    .size(13)
                    .color(self.palette().text_primary),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8);

        if read_entries.is_empty() {
            read_col = read_col.push(
                text("Nenhuma confirmação de visualização ainda.")
                    .size(12)
                    .color(self.palette().text_subtle),
            );
        } else {
            for entry in &read_entries {
                let ts = entry.played_at.or(entry.read_at).unwrap_or(0);
                let ts_label = format_receipt_timestamp(ts, now_date);
                let sub = if entry.played_at.is_some() {
                    format!("Reproduzida · {ts_label}")
                } else {
                    ts_label
                };
                read_col = read_col.push(self.view_receipt_person_row(
                    entry,
                    sub,
                    is_group.then(|| info.chat_jid.clone()),
                ));
            }
        }
        body_col = body_col.push(
            container(read_col)
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
        );

        // Seção Entregue a
        let mut deliv_col = column![
            row![
                icons::icon(icons::DOUBLE_CHECK, 16.0, self.palette().text_muted),
                text(format!("Entregue a ({})", delivered_entries.len()))
                    .size(13)
                    .color(self.palette().text_primary),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8);

        if delivered_entries.is_empty() {
            let empty_msg = if info.receipts.is_empty() {
                "Aguardando confirmação de entrega."
            } else {
                "Todos os destinatários já visualizaram."
            };
            deliv_col = deliv_col.push(text(empty_msg).size(12).color(self.palette().text_subtle));
        } else {
            for entry in &delivered_entries {
                let ts = entry.delivered_at.unwrap_or(0);
                let sub = format_receipt_timestamp(ts, now_date);
                deliv_col = deliv_col.push(self.view_receipt_person_row(
                    entry,
                    sub,
                    is_group.then(|| info.chat_jid.clone()),
                ));
            }
        }
        body_col = body_col.push(
            container(deliv_col)
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
        );

        column![
            self.view_drawer_header("Dados da mensagem", false),
            h_divider(),
            scrollable(body_col)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_receipt_person_row<'a>(
        &'a self,
        entry: &'a MessageReceiptEntry,
        subtitle: String,
        common_gid: Option<String>,
    ) -> Element<'a, Message> {
        let av = self.view_avatar(&entry.recipient_jid, &entry.display_name, false, 34.0, true);
        let row_body = row![
            av,
            column![
                text(truncate_chars(&entry.display_name, 26))
                    .size(13)
                    .color(self.palette().text_primary)
                    .wrapping(text::Wrapping::None),
                text(subtitle)
                    .size(11)
                    .color(self.palette().text_muted)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(1)
            .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        button(row_body)
            .on_press(Message::OpenContactProfile {
                jid: entry.recipient_jid.clone(),
                common_gid,
            })
            .padding([5, 6])
            .width(Length::Fill)
            .style(menu_item_style)
            .into()
    }

    fn view_contact_profile_panel<'a>(
        &'a self,
        data: &'a ContactProfileData,
        common_gid: Option<&'a str>,
        tab: InfoTab,
        loading: bool,
    ) -> Element<'a, Message> {
        let now_date = Local::now().date_naive();
        let show_back = self.previous_right_panel.is_some();
        let mut body_col = column![].spacing(12).padding([16, 14]).width(Length::Fill);

        let large_avatar = self.view_avatar(&data.jid, &data.display_name, false, 120.0, true);
        let clickable_avatar = mouse_area(large_avatar)
            .interaction(iced::mouse::Interaction::Pointer)
            .on_press(Message::OpenPhotoLightbox {
                jid: data.jid.clone(),
                title: data.display_name.clone(),
                is_group: false,
                common_gid: common_gid.map(ToOwned::to_owned),
            });

        let mut hero = column![
            clickable_avatar,
            row![
                icons::icon(icons::EXPAND, 12.0, self.palette().text_subtle),
                text("Clique na foto para ampliar")
                    .size(10.5)
                    .color(self.palette().text_subtle),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            text(&data.display_name)
                .size(18.5)
                .color(self.palette().text_primary),
        ]
        .spacing(6)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        if let Some(phone) = &data.phone_number {
            if phone != &data.display_name {
                hero = hero.push(text(phone).size(13).color(self.palette().text_muted));
            }
        }
        if let Some(vname) = &data.verified_name {
            if vname != &data.display_name {
                hero = hero.push(text(format!("Conta comercial: {vname}")).size(11.5).color(ACCENT_BRIGHT));
            }
        }

        let dm_target = data.dm_chat_jid.clone().unwrap_or_else(|| data.jid.clone());
        let is_current_dm = self.selected_chat.as_deref() == Some(dm_target.as_str());
        if !is_current_dm {
            hero = hero.push(
                button(
                    row![
                        icons::icon(icons::CHAT_BUBBLE, 15.0, Color::BLACK),
                        text("Conversar").size(12.5).color(Color::BLACK),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::OpenDmFromProfile(dm_target))
                .padding([7, 16])
                .style(accent_pill_button_style),
            );
        }

        body_col = body_col.push(
            container(hero)
                .width(Length::Fill)
                .padding([16, 12])
                .style(info_section_card_style),
        );

        if let Some(about) = &data.about {
            body_col = body_col.push(
                container(
                    column![
                        text("Recado").size(11.5).color(ACCENT_BRIGHT),
                        text(about).size(13).color(self.palette().text_primary),
                    ]
                    .spacing(4),
                )
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
            );
        } else if loading {
            body_col = body_col.push(
                container(
                    text("Carregando informações do perfil...")
                        .size(11.5)
                        .color(self.palette().text_subtle),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }

        // Tabs: Mídias | Links | Documentos
        let active_tab = if tab == InfoTab::Members {
            InfoTab::Media
        } else {
            tab
        };
        let tabs_row = row![
            view_info_tab_btn(
                format!("Mídias ({})", data.shared.media.len()),
                active_tab == InfoTab::Media,
                InfoTab::Media,
            ),
            view_info_tab_btn(
                format!("Links ({})", data.shared.links.len()),
                active_tab == InfoTab::Links,
                InfoTab::Links,
            ),
            view_info_tab_btn(
                format!("Docs ({})", data.shared.documents.len()),
                active_tab == InfoTab::Documents,
                InfoTab::Documents,
            ),
        ]
        .spacing(6)
        .width(Length::Fill);

        let mut shared_col = column![
            row![
                text("Mídias, links e documentos").size(12.5).color(self.palette().text_primary),
                Space::new().width(Length::Fill),
                text(&data.shared_scope_label).size(10.5).color(self.palette().text_subtle),
            ]
            .align_y(Alignment::Center),
            tabs_row,
        ]
        .spacing(10)
        .width(Length::Fill);
        shared_col = shared_col.push(self.view_shared_items_tab(
            &data.shared,
            active_tab,
            now_date,
            data.dm_chat_jid.as_deref().or(common_gid),
        ));
        body_col = body_col.push(
            container(shared_col)
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
        );

        // Grupos em comum
        if !data.common_groups.is_empty() {
            let mut groups_col = column![
                text(format!("Grupos em comum ({})", data.common_groups.len()))
                    .size(12.5)
                    .color(self.palette().text_primary),
            ]
            .spacing(6);
            for grp in &data.common_groups {
                let av = self.view_avatar(&grp.jid, &grp.name, true, 32.0, false);
                groups_col = groups_col.push(
                    button(
                        row![
                            av,
                            text(truncate_chars(&grp.name, 28))
                                .size(13)
                                .color(self.palette().text_primary)
                                .wrapping(text::Wrapping::None)
                                .width(Length::Fill),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center)
                        .width(Length::Fill),
                    )
                    .on_press(Message::SelectChat(grp.jid.clone()))
                    .padding([5, 6])
                    .width(Length::Fill)
                    .style(menu_item_style),
                );
            }
            body_col = body_col.push(
                container(groups_col)
                    .width(Length::Fill)
                    .padding(12)
                    .style(info_section_card_style),
            );
        }

        column![
            self.view_drawer_header("Dados do contato", show_back),
            h_divider(),
            scrollable(body_col)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_group_info_panel<'a>(
        &'a self,
        data: &'a GroupInfoData,
        tab: InfoTab,
        loading: bool,
    ) -> Element<'a, Message> {
        let now_date = Local::now().date_naive();
        let mut body_col = column![].spacing(12).padding([16, 14]).width(Length::Fill);

        let large_avatar = self.view_avatar(&data.jid, &data.name, true, 120.0, false);
        let clickable_avatar = mouse_area(large_avatar)
            .interaction(iced::mouse::Interaction::Pointer)
            .on_press(Message::OpenPhotoLightbox {
                jid: data.jid.clone(),
                title: data.name.clone(),
                is_group: true,
                common_gid: None,
            });

        let count_label = if data.participant_count > 0 {
            format!("Grupo · {} participantes", data.participant_count)
        } else {
            "Grupo".to_string()
        };

        let pal = self.palette();
        let name_block: Element<'a, Message> = if let Some(ref draft_subj) = self.editing_group_subject {
            row![
                text_input("Nome do grupo", draft_subj)
                    .on_input(Message::GroupSubjectInputChanged)
                    .on_submit(Message::SaveGroupSubject)
                    .padding([6, 10])
                    .size(14)
                    .style(pill_input_style)
                    .width(Length::Fill),
                button(icons::icon(icons::CHECK, 16.0, Color::BLACK))
                    .on_press(Message::SaveGroupSubject)
                    .padding([6, 8])
                    .style(accent_pill_button_style),
                button(icons::icon(icons::CLOSE, 15.0, pal.text_muted))
                    .on_press(Message::CancelEditGroupSubject)
                    .padding([6, 6])
                    .style(icon_ghost_button_style),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
        } else {
            row![
                text(&data.name).size(18.5).color(pal.text_primary),
                button(icons::icon(icons::EDIT, 14.0, pal.text_muted))
                    .on_press(Message::StartEditGroupSubject(data.name.clone()))
                    .padding(4)
                    .style(icon_ghost_button_style),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        };

        let invite_btn = button(
            row![
                icons::icon(icons::LINK, 14.0, WA_GREEN),
                text("Link de convite").size(12).color(WA_GREEN),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .on_press(Message::RequestGroupInviteLink(data.jid.clone()))
        .padding([6, 12])
        .style(secondary_pill_button_style);

        let hero = column![
            clickable_avatar,
            row![
                icons::icon(icons::EXPAND, 12.0, pal.text_subtle),
                text("Clique na foto para ampliar")
                    .size(10.5)
                    .color(pal.text_subtle),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            name_block,
            text(count_label).size(12.5).color(pal.text_muted),
            invite_btn,
        ]
        .spacing(6)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        body_col = body_col.push(
            container(hero)
                .width(Length::Fill)
                .padding([16, 12])
                .style(info_section_card_style),
        );

        let desc_widget: Element<'a, Message> = if let Some(ref draft_desc) = self.editing_group_description {
            column![
                text("Descrição").size(11.5).color(ACCENT_BRIGHT),
                text_input("Descrição do grupo", draft_desc)
                    .on_input(Message::GroupDescriptionInputChanged)
                    .on_submit(Message::SaveGroupDescription)
                    .padding([6, 10])
                    .size(12.5)
                    .style(pill_input_style)
                    .width(Length::Fill),
                row![
                    button(text("Salvar").size(12).color(Color::BLACK))
                        .on_press(Message::SaveGroupDescription)
                        .padding([5, 12])
                        .style(accent_pill_button_style),
                    button(text("Cancelar").size(12).color(pal.text_muted))
                        .on_press(Message::CancelEditGroupDescription)
                        .padding([5, 10])
                        .style(ghost_pill_button_style),
                ]
                .spacing(6),
            ]
            .spacing(6)
            .into()
        } else {
            let desc_text = data.description.as_deref().unwrap_or("Sem descrição");
            column![
                row![
                    text("Descrição").size(11.5).color(ACCENT_BRIGHT).width(Length::Fill),
                    button(icons::icon(icons::EDIT, 13.0, pal.text_muted))
                        .on_press(Message::StartEditGroupDescription(
                            data.description.clone().unwrap_or_default(),
                        ))
                        .padding(3)
                        .style(icon_ghost_button_style),
                ]
                .align_y(Alignment::Center),
                text(desc_text).size(12.5).color(if data.description.is_some() {
                    pal.text_primary
                } else {
                    pal.text_subtle
                }),
            ]
            .spacing(4)
            .into()
        };
        body_col = body_col.push(
            container(desc_widget)
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
        );
        if loading && data.description.is_none() {
            body_col = body_col.push(
                container(
                    text("Sincronizando participantes e descrição...")
                        .size(11.5)
                        .color(pal.text_subtle),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }

        let tabs_row = row![
            view_info_tab_btn(
                format!("Membros ({})", data.participants.len()),
                tab == InfoTab::Members,
                InfoTab::Members,
            ),
            view_info_tab_btn(
                format!("Mídias ({})", data.shared.media.len()),
                tab == InfoTab::Media,
                InfoTab::Media,
            ),
            view_info_tab_btn(
                format!("Links ({})", data.shared.links.len()),
                tab == InfoTab::Links,
                InfoTab::Links,
            ),
            view_info_tab_btn(
                format!("Docs ({})", data.shared.documents.len()),
                tab == InfoTab::Documents,
                InfoTab::Documents,
            ),
        ]
        .spacing(4)
        .width(Length::Fill);

        let mut tab_card = column![tabs_row].spacing(10).width(Length::Fill);
        if tab == InfoTab::Members {
            let mut members_col = column![].spacing(4).width(Length::Fill);
            if data.participants.is_empty() {
                members_col = members_col.push(
                    text("Nenhum participante carregado ainda.")
                        .size(12)
                        .color(self.palette().text_subtle),
                );
            } else {
                for p in &data.participants {
                    let av = self.view_avatar(&p.jid, &p.display_name, false, 34.0, true);
                    let mut top = row![
                        text(truncate_chars(&p.display_name, 22))
                            .size(13)
                            .color(self.palette().text_primary)
                            .wrapping(text::Wrapping::None)
                            .width(Length::Fill),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center);

                    if p.is_super_admin || p.is_admin {
                        let badge_text = if p.is_super_admin { "Criador" } else { "Admin" };
                        top = top.push(
                            container(text(badge_text).size(10).color(ACCENT_BRIGHT))
                                .padding([2, 6])
                                .style(|_| container::Style {
                                    background: Some(Background::Color(self.palette().bg_chip_active)),
                                    border: Border {
                                        radius: 6.0.into(),
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                }),
                        );
                    }

                    let mut text_col = column![top].spacing(1).width(Length::Fill);
                    if let Some(ref phone) = p.phone_number {
                        if phone != &p.display_name {
                            text_col = text_col.push(
                                text(phone)
                                    .size(11)
                                    .color(self.palette().text_muted)
                                    .wrapping(text::Wrapping::None),
                            );
                        }
                    }

                    let member_menu_open =
                        self.open_group_member_menu.as_deref() == Some(p.jid.as_str());
                    let identity_btn = button(
                        row![av, text_col]
                            .spacing(10)
                            .align_y(Alignment::Center)
                            .width(Length::Fill),
                    )
                    .on_press(Message::OpenContactProfile {
                        jid: p.jid.clone(),
                        common_gid: Some(data.jid.clone()),
                    })
                    .padding([5, 6])
                    .width(Length::Fill)
                    .style(menu_item_style);

                    let mut top_member_row = row![identity_btn]
                        .spacing(4)
                        .align_y(Alignment::Center)
                        .width(Length::Fill);

                    if !p.is_super_admin {
                        top_member_row = top_member_row.push(
                            button(
                                container(icons::icon(
                                    icons::MORE_VERT,
                                    16.0,
                                    if member_menu_open {
                                        WA_GREEN
                                    } else {
                                        self.palette().text_muted
                                    },
                                ))
                                .width(Length::Fill)
                                .height(Length::Fill)
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center),
                            )
                            .on_press(Message::ToggleGroupMemberMenu(p.jid.clone()))
                            .width(Length::Fixed(28.0))
                            .height(Length::Fixed(28.0))
                            .padding(0)
                            .style(icon_ghost_button_style),
                        );
                    }

                    let mut member_row = column![top_member_row].spacing(2);

                    if !p.is_super_admin && member_menu_open {
                        let admin_label = if p.is_admin {
                            "Remover admin"
                        } else {
                            "Promover a admin"
                        };
                        let admin_action = if p.is_admin {
                            GroupMemberAction::Demote
                        } else {
                            GroupMemberAction::Promote
                        };
                        member_row = member_row.push(
                            container(
                                row![
                                    button(text(admin_label).size(11.5).color(WA_GREEN))
                                        .on_press(Message::GroupMemberQuickAction {
                                            group_jid: data.jid.clone(),
                                            participant_jid: p.jid.clone(),
                                            action: admin_action,
                                        })
                                        .padding([4, 10])
                                        .style(secondary_pill_button_style),
                                    button(text("Remover do grupo").size(11.5).color(DANGER))
                                        .on_press(Message::GroupMemberQuickAction {
                                            group_jid: data.jid.clone(),
                                            participant_jid: p.jid.clone(),
                                            action: GroupMemberAction::Remove,
                                        })
                                        .padding([4, 10])
                                        .style(ghost_pill_button_style),
                                ]
                                .spacing(6),
                            )
                            .padding(iced::Padding {
                                top: 2.0,
                                right: 6.0,
                                bottom: 6.0,
                                left: 48.0,
                            }),
                        );
                    }

                    members_col = members_col.push(member_row);
                }
            }
            tab_card = tab_card.push(members_col);
        } else {
            tab_card = tab_card.push(self.view_shared_items_tab(
                &data.shared,
                tab,
                now_date,
                Some(data.jid.as_str()),
            ));
        }

        body_col = body_col.push(
            container(tab_card)
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
        );

        body_col = body_col.push(
            button(
                row![
                    icons::icon(icons::LOGOUT_GROUP, 16.0, DANGER),
                    text("Sair do grupo").size(13).color(DANGER),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press(Message::RequestLeaveGroup(data.jid.clone()))
            .padding([10, 14])
            .width(Length::Fill)
            .style(|theme, status| danger_outline_button_style(theme, true, status)),
        );

        column![
            self.view_drawer_header("Dados do grupo", false),
            h_divider(),
            scrollable(body_col)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_shared_items_tab<'a>(
        &'a self,
        shared: &'a SharedItemsBundle,
        tab: InfoTab,
        now_date: NaiveDate,
        chat_jid: Option<&'a str>,
    ) -> Element<'a, Message> {
        let mut list = column![].spacing(6).width(Length::Fill);
        match tab {
            InfoTab::Media => {
                if shared.media.is_empty() {
                    return text("Nenhuma mídia encontrada nas mensagens recentes.")
                        .size(12)
                        .color(self.palette().text_subtle)
                        .into();
                }
                let mut grid = column![].spacing(6).width(Length::Fill);
                let items: Vec<_> = shared.media.iter().take(42).collect();
                for chunk in items.chunks(3) {
                    let mut row_cells = row![].spacing(6).width(Length::Fill);
                    for item in chunk {
                        let is_video = item.kind == ChatMediaKind::Video;
                        let preview_path = if is_video {
                            item.thumb_path.as_deref()
                        } else {
                            item.local_path.as_deref().or(item.thumb_path.as_deref())
                        };
                        let handle_opt = preview_path.and_then(|p| self.media_handles.get(p));
                        let bg_visual: Element<'a, Message> = if let Some(handle) = handle_opt {
                            image(handle.clone())
                                .width(Length::Fixed(MEDIA_GRID_CELL))
                                .height(Length::Fixed(MEDIA_GRID_CELL))
                                .content_fit(ContentFit::Cover)
                                .into()
                        } else {
                            let fallback_icon = match item.kind {
                                ChatMediaKind::Video => icons::VIDEO,
                                ChatMediaKind::Sticker => icons::STICKER,
                                _ => icons::IMAGE,
                            };
                            container(icons::icon(fallback_icon, 24.0, self.palette().text_muted))
                                .width(Length::Fixed(MEDIA_GRID_CELL))
                                .height(Length::Fixed(MEDIA_GRID_CELL))
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center)
                                .style(media_grid_cell_style)
                                .into()
                        };

                        let mut stack = Stack::new()
                            .width(Length::Fixed(MEDIA_GRID_CELL))
                            .height(Length::Fixed(MEDIA_GRID_CELL))
                            .push(bg_visual);

                        if is_video {
                            stack = stack.push(
                                container(
                                    container(icons::icon(icons::PLAY, 16.0, Color::WHITE))
                                        .width(Length::Fixed(30.0))
                                        .height(Length::Fixed(30.0))
                                        .align_x(Alignment::Center)
                                        .align_y(Alignment::Center)
                                        .style(media_circle_overlay_style),
                                )
                                .width(Length::Fill)
                                .height(Length::Fill)
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center),
                            );
                            if let Some(dur) = item.duration_secs {
                                stack = stack.push(
                                    container(
                                        container(
                                            text(format_media_duration(dur))
                                                .size(9.5)
                                                .color(Color::WHITE),
                                        )
                                        .padding([2, 5])
                                        .style(media_badge_pill_style),
                                    )
                                    .width(Length::Fill)
                                    .height(Length::Fill)
                                    .padding(4)
                                    .align_x(Alignment::Start)
                                    .align_y(Alignment::End),
                                );
                            }
                        }

                        let cell_container = container(stack)
                            .width(Length::Fixed(MEDIA_GRID_CELL))
                            .height(Length::Fixed(MEDIA_GRID_CELL))
                            .clip(true)
                            .style(media_grid_cell_style);

                        let on_press_msg = if let Some(ref lp) = item.local_path {
                            if is_video {
                                Some(Message::OpenVideoModal {
                                    local_path: lp.clone(),
                                    caption: (!item.caption.trim().is_empty())
                                        .then(|| item.caption.clone()),
                                    is_gif: false,
                                })
                            } else {
                                Some(Message::OpenMediaLightbox {
                                    local_path: lp.clone(),
                                    caption: (!item.caption.trim().is_empty())
                                        .then(|| item.caption.clone()),
                                    file_name: file_name_from_path(lp),
                                })
                            }
                        } else {
                            chat_jid.map(|cj| Message::DownloadMediaInChat {
                                chat_jid: cj.to_string(),
                                message_id: item.message_id.clone(),
                            })
                        };

                        let cell: Element<'a, Message> = if let Some(msg) = on_press_msg {
                            mouse_area(cell_container)
                                .interaction(iced::mouse::Interaction::Pointer)
                                .on_press(msg)
                                .into()
                        } else {
                            cell_container.into()
                        };
                        row_cells = row_cells.push(cell);
                    }
                    grid = grid.push(row_cells);
                }
                return grid.into();
            }
            InfoTab::Links => {
                if shared.links.is_empty() {
                    return text("Nenhum link encontrado nas mensagens recentes.")
                        .size(12)
                        .color(self.palette().text_subtle)
                        .into();
                }
                for link in shared.links.iter().take(40) {
                    list = list.push(
                        button(
                            row![
                                container(icons::icon(icons::LINK, 17.0, RECEIPT_BLUE))
                                    .width(Length::Fixed(34.0))
                                    .height(Length::Fixed(34.0))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center)
                                    .style(|_| container::Style {
                                        background: Some(Background::Color(self.palette().bg_surface)),
                                        border: Border {
                                            radius: 8.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                                column![
                                    text(truncate_chars(&link.url, 34))
                                        .size(12)
                                        .color(RECEIPT_BLUE),
                                    text(format!(
                                        "{} · {} (clique p/ copiar)",
                                        link.sender_name,
                                        format_chat_list_time(link.timestamp, now_date)
                                    ))
                                    .size(10.5)
                                    .color(self.palette().text_muted),
                                ]
                                .spacing(1)
                                .width(Length::Fill),
                            ]
                            .spacing(10)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::CopyText(link.url.clone()))
                        .padding([6, 8])
                        .width(Length::Fill)
                        .style(menu_item_style),
                    );
                }
            }
            InfoTab::Documents => {
                if shared.documents.is_empty() {
                    return text("Nenhum documento encontrado nas mensagens recentes.")
                        .size(12)
                        .color(self.palette().text_subtle)
                        .into();
                }
                for doc in shared.documents.iter().take(40) {
                    let doc_name = doc
                        .file_name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| (!doc.caption.trim().is_empty()).then_some(doc.caption.as_str()))
                        .unwrap_or("Documento");
                    let badge = document_badge_info(doc_name);
                    let mut meta_parts = Vec::new();
                    if let Some(len) = doc.file_length
                        && len > 0
                    {
                        meta_parts.push(format_file_size(len));
                    }
                    meta_parts.push(doc.sender_name.clone());
                    meta_parts.push(format_chat_list_time(doc.timestamp, now_date));

                    let mut actions_row = row![].spacing(6).align_y(Alignment::Center);
                    if let Some(ref lp) = doc.local_path
                        && !lp.is_empty()
                    {
                        let save_name = doc_name.to_string();
                        actions_row = actions_row
                            .push(
                                button(text("Abrir").size(10.5).color(Color::BLACK))
                                    .on_press(Message::OpenDocumentFile(lp.clone()))
                                    .padding([3, 9])
                                    .style(accent_pill_button_style),
                            )
                            .push(
                                button(text("Salvar como").size(10.5).color(self.palette().text_primary))
                                    .on_press(Message::SaveMediaAs {
                                        source_path: lp.clone(),
                                        file_name: save_name,
                                    })
                                    .padding([3, 9])
                                    .style(secondary_pill_button_style),
                            );
                    } else if let Some(cj) = chat_jid {
                        actions_row = actions_row.push(
                            button(
                                row![
                                    icons::icon(icons::DOWNLOAD, 12.0, self.palette().text_primary),
                                    text("Baixar").size(10.5).color(self.palette().text_primary),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .on_press(Message::DownloadMediaInChat {
                                chat_jid: cj.to_string(),
                                message_id: doc.message_id.clone(),
                            })
                            .padding([3, 9])
                            .style(secondary_pill_button_style),
                        );
                    }

                    let badge_color = badge.color;
                    list = list.push(
                        container(
                            column![
                                row![
                                    container(
                                        text(badge.label)
                                            .size(10.0)
                                            .color(Color::WHITE),
                                    )
                                    .width(Length::Fixed(38.0))
                                    .height(Length::Fixed(40.0))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center)
                                    .style(move |_| doc_badge_style(badge_color)),
                                    column![
                                        text(truncate_chars(doc_name, 28))
                                            .size(12.5)
                                            .color(self.palette().text_primary),
                                        text(meta_parts.join(" · "))
                                            .size(10.5)
                                            .color(self.palette().text_muted),
                                    ]
                                    .spacing(2)
                                    .width(Length::Fill),
                                ]
                                .spacing(10)
                                .align_y(Alignment::Center),
                                actions_row,
                            ]
                            .spacing(6),
                        )
                        .padding([8, 10])
                        .width(Length::Fill)
                        .style(shared_item_row_style),
                    );
                }
            }
            InfoTab::Members => {}
        }
        list.into()
    }

    fn view_photo_lightbox<'a>(&'a self, lb: &'a PhotoLightboxState) -> Element<'a, Message> {
        let backdrop = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(BG_LIGHTBOX)),
                    ..Default::default()
                }),
        )
        .on_press(Message::ClosePhotoLightbox);

        let top_bar = row![
            text(&lb.title).size(17).color(TEXT_PRIMARY).width(Length::Fill),
            if lb.loading {
                Element::from(
                    text("Carregando alta resolução...")
                        .size(12)
                        .color(TEXT_MUTED),
                )
            } else {
                Element::from(Space::new().width(0).height(0))
            },
            button(
                container(icons::icon(icons::CLOSE, 22.0, TEXT_PRIMARY))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .on_press(Message::ClosePhotoLightbox)
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(38.0))
            .padding(0)
            .style(icon_ghost_button_style),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .padding([16, 24]);

        let photo_elem: Element<'a, Message> = if let Some(ref p) = lb.full_path
            && let Some((_, handle)) = self.full_photo_handles.get(&lb.jid)
            && !p.is_empty()
        {
            image(handle.clone())
                .width(Length::Fixed(480.0))
                .height(Length::Fixed(480.0))
                .content_fit(ContentFit::Contain)
                .into()
        } else {
            self.view_avatar(&lb.jid, &lb.title, lb.is_group, 320.0, true)
        };

        let center_photo = container(
            mouse_area(photo_elem).on_press(Message::ClosePhotoLightbox),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

        let foreground = column![top_bar, center_photo]
            .width(Length::Fill)
            .height(Length::Fill);

        Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(backdrop)
            .push(foreground)
            .into()
    }

    fn view_forward_modal<'a>(&'a self, modal: &'a ForwardModalState) -> Element<'a, Message> {
        let header = row![
            button(icons::icon(icons::CLOSE, 18.0, self.palette().text_muted))
                .on_press(Message::CancelForward)
                .padding(4)
                .style(icon_ghost_button_style),
            text(match &modal.source {
                ForwardSource::ChannelPost { .. } => "Encaminhar publicação".to_string(),
                ForwardSource::ChatMessages { .. } if modal.item_count == 1 => {
                    "Encaminhar mensagem".to_string()
                }
                ForwardSource::ChatMessages { .. } => {
                    format!("Encaminhar {} mensagens", modal.item_count)
                }
            })
            .size(16)
            .color(self.palette().text_primary),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        let search_box = container(
            row![
                icons::icon(icons::SEARCH, 16.0, self.palette().text_muted),
                text_input("Pesquisar contato ou grupo", &modal.search)
                    .on_input(Message::ForwardSearchChanged)
                    .padding([6, 4])
                    .size(13)
                    .style(borderless_input_style)
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([2, 12])
        .width(Length::Fill)
        .style(search_pill_style);

        let needle = modal.search.trim().to_lowercase();
        let mut list = column![].spacing(2).width(Length::Fill);

        for chat in &self.chats {
            if !needle.is_empty()
                && !chat.name.to_lowercase().contains(&needle)
                && !chat
                    .phone_number
                    .as_deref()
                    .map(|p| p.contains(&needle))
                    .unwrap_or(false)
            {
                continue;
            }
            let selected = modal.selected_targets.contains(&chat.jid);
            let checkbox = container(if selected {
                Element::from(icons::icon(icons::CHECK, 13.0, Color::BLACK))
            } else {
                Element::from(Space::new().width(13.0).height(13.0))
            })
            .width(Length::Fixed(20.0))
            .height(Length::Fixed(20.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |theme| checkbox_style(theme, selected));

            let av = self.view_avatar(&chat.jid, &chat.name, chat.is_group, 38.0, false);
            let item = button(
                row![
                    checkbox,
                    av,
                    column![
                        text(&chat.name).size(14).color(self.palette().text_primary),
                        text(
                            chat_subtitle(chat)
                                .unwrap_or_else(|| if chat.is_group {
                                    "Grupo".to_string()
                                } else {
                                    String::new()
                                })
                        )
                        .size(11.5)
                        .color(self.palette().text_muted),
                    ]
                    .spacing(1)
                    .width(Length::Fill),
                ]
                .spacing(12)
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .on_press(Message::ToggleForwardTarget(chat.jid.clone()))
            .padding([8, 10])
            .width(Length::Fill)
            .style(move |theme, status| chat_item_style(theme, selected, status));

            list = list.push(item);
        }

        let target_count = modal.selected_targets.len();
        let can_send = target_count > 0;
        let mut send_btn = button(
            row![
                icons::icon(icons::SEND, 16.0, if can_send { Color::BLACK } else { self.palette().text_subtle }),
                text("Encaminhar")
                    .size(13)
                    .color(if can_send { Color::BLACK } else { self.palette().text_subtle }),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([9, 18])
        .style(if can_send {
            accent_pill_button_style
        } else {
            disabled_pill_button_style
        });
        if can_send {
            send_btn = send_btn.on_press(Message::ConfirmForward);
        }

        let footer = row![
            text(match target_count {
                0 => "Selecione ao menos uma conversa".to_string(),
                1 => "1 conversa selecionada".to_string(),
                n => format!("{n} conversas selecionadas"),
            })
            .size(12.5)
            .color(self.palette().text_muted),
            Space::new().width(Length::Fill),
            send_btn,
        ]
        .align_y(Alignment::Center);

        let card = container(
            column![
                header,
                search_box,
                scrollable(list)
                    .direction(thin_scrollbar_direction())
                    .style(thin_scrollable_style)
                    .height(Length::Fixed(320.0))
                    .width(Length::Fill),
                footer,
            ]
            .spacing(14),
        )
        .width(Length::Fixed(440.0))
        .padding(20)
        .style(modal_card_style);

        let backdrop = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(BG_BACKDROP)),
                    ..Default::default()
                }),
        )
        .on_press(Message::CancelForward);

        let centered_card = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(backdrop)
            .push(centered_card)
            .into()
    }

    fn view_delete_modal<'a>(&'a self, modal: &'a DeleteModalState) -> Element<'a, Message> {
        let title = if modal.message_ids.len() == 1 {
            "Apagar mensagem?"
        } else {
            "Apagar mensagens?"
        };

        let mut actions = column![].spacing(8).width(Length::Fill);

        if modal.can_delete_for_everyone {
            actions = actions.push(
                button(
                    container(text("Apagar para todos").size(13.5).color(Color::BLACK))
                        .width(Length::Fill)
                        .align_x(Alignment::Center),
                )
                .on_press(Message::ConfirmDeleteForEveryone)
                .padding([10, 16])
                .width(Length::Fill)
                .style(danger_pill_button_style),
            );
        }

        actions = actions.push(
            button(
                container(text("Apagar para mim").size(13.5).color(self.palette().text_primary))
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .on_press(Message::ConfirmDeleteForMe)
            .padding([10, 16])
            .width(Length::Fill)
            .style(secondary_pill_button_style),
        );

        actions = actions.push(
            button(
                container(text("Cancelar").size(13.5).color(ACCENT_BRIGHT))
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .on_press(Message::CancelDelete)
            .padding([10, 16])
            .width(Length::Fill)
            .style(ghost_pill_button_style),
        );

        let card = container(
            column![
                text(title).size(17).color(self.palette().text_primary),
                text(if modal.can_delete_for_everyone {
                    "Escolha se deseja apagar somente neste dispositivo ou para todos na conversa."
                } else {
                    "Esta mensagem será removida da sua conversa."
                })
                .size(13)
                .color(self.palette().text_muted),
                actions,
            ]
            .spacing(16),
        )
        .width(Length::Fixed(370.0))
        .padding(22)
        .style(modal_card_style);

        let backdrop = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(BG_BACKDROP)),
                    ..Default::default()
                }),
        )
        .on_press(Message::CancelDelete);

        let centered_card = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(backdrop)
            .push(centered_card)
            .into()
    }

    fn view_sticker_content<'a>(
        &'a self,
        msg: &'a ChatMessage,
        media: &'a MessageMediaInfo,
        meta_inline: row::Row<'a, Message>,
    ) -> Element<'a, Message> {
        let ready_local = (media.download_state == MediaDownloadState::Ready)
            .then_some(media.local_path.as_deref())
            .flatten();

        let sticker_handle = ready_local
            .and_then(|lp| {
                self.animated_stickers
                    .get(lp)
                    .and_then(|st| st.frames.get(st.current_frame).map(|(h, _)| h))
            })
            .or_else(|| ready_local.and_then(|lp| self.media_handles.get(lp)))
            .or_else(|| {
                media
                    .thumb_path
                    .as_deref()
                    .and_then(|tp| self.media_handles.get(tp))
            });

        let visual: Element<'a, Message> = if let Some(handle) = sticker_handle {
            image(handle.clone())
                .width(Length::Fixed(STICKER_SIZE))
                .height(Length::Fixed(STICKER_SIZE))
                .content_fit(ContentFit::Contain)
                .into()
        } else {
            container(icons::icon(icons::STICKER, 42.0, self.palette().text_muted))
                .width(Length::Fixed(STICKER_SIZE))
                .height(Length::Fixed(STICKER_SIZE))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(transparent_sticker_placeholder_style)
                .into()
        };

        let mut stack = Stack::new()
            .width(Length::Fixed(STICKER_SIZE))
            .height(Length::Fixed(STICKER_SIZE))
            .push(visual);

        if let Some(overlay) = self.view_media_state_overlay(msg, media, false) {
            stack = stack.push(overlay);
        }

        stack = stack.push(
            container(
                container(meta_inline)
                    .padding([2, 6])
                    .style(media_badge_pill_style),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(4)
            .align_x(Alignment::End)
            .align_y(Alignment::End),
        );

        stack.into()
    }

    fn view_visual_media_content<'a>(
        &'a self,
        msg: &'a ChatMessage,
        media: &'a MessageMediaInfo,
        meta_inline: row::Row<'a, Message>,
        avail_width: f32,
    ) -> Element<'a, Message> {
        let is_video = media.kind == ChatMediaKind::Video;
        let max_w = MEDIA_MAX_WIDTH.min(avail_width.max(180.0));
        let (card_w, card_h) =
            proportional_media_size(media.width, media.height, max_w, MEDIA_MAX_HEIGHT);
        let caption = media
            .caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let is_ready = media.download_state == MediaDownloadState::Ready
            && media.local_path.as_deref().is_some();

        let display_handle = if !is_video && is_ready {
            media
                .local_path
                .as_deref()
                .and_then(|lp| self.media_handles.get(lp))
                .or_else(|| {
                    media
                        .thumb_path
                        .as_deref()
                        .and_then(|tp| self.media_handles.get(tp))
                })
        } else {
            media
                .thumb_path
                .as_deref()
                .and_then(|tp| self.media_handles.get(tp))
        };

        let base_visual: Element<'a, Message> = if let Some(handle) = display_handle {
            image(handle.clone())
                .width(Length::Fixed(card_w))
                .height(Length::Fixed(card_h))
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            let icon_bytes = if is_video {
                icons::VIDEO
            } else {
                icons::IMAGE
            };
            container(icons::icon(icon_bytes, 38.0, self.palette().text_subtle))
                .width(Length::Fixed(card_w))
                .height(Length::Fixed(card_h))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(media_placeholder_bg_style)
                .into()
        };

        let mut stack = Stack::new()
            .width(Length::Fixed(card_w))
            .height(Length::Fixed(card_h))
            .push(base_visual);

        if is_video {
            let mut badge_parts = Vec::new();
            if media.is_gif {
                badge_parts.push("GIF".to_string());
            } else if let Some(dur) = media.duration_secs {
                badge_parts.push(format_media_duration(dur));
            }
            if let Some(len) = media.file_length
                && len > 0
            {
                badge_parts.push(format_file_size(len));
            }
            if !badge_parts.is_empty() {
                stack = stack.push(
                    container(
                        container(
                            row![
                                icons::icon(icons::VIDEO, 11.0, Color::WHITE),
                                text(badge_parts.join(" · ")).size(10.5).color(Color::WHITE),
                            ]
                            .spacing(4)
                            .align_y(Alignment::Center),
                        )
                        .padding([3, 7])
                        .style(media_badge_pill_style),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(8)
                    .align_x(Alignment::Start)
                    .align_y(Alignment::Start),
                );
            }
        }

        if let Some(overlay) = self.view_media_state_overlay(msg, media, is_video) {
            stack = stack.push(overlay);
        }

        if caption.is_none() {
            stack = stack.push(
                container(
                    container(meta_inline)
                        .padding([2, 6])
                        .style(media_badge_pill_style),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(6)
                .align_x(Alignment::End)
                .align_y(Alignment::End),
            );

            let card = container(stack)
                .width(Length::Fixed(card_w))
                .height(Length::Fixed(card_h))
                .clip(true)
                .style(media_card_frame_style);

            return if is_ready
                && let Some(ref lp) = media.local_path
            {
                let msg = if is_video {
                    Message::OpenVideoModal {
                        local_path: lp.clone(),
                        caption: None,
                        is_gif: media.is_gif,
                    }
                } else {
                    Message::OpenMediaLightbox {
                        local_path: lp.clone(),
                        caption: None,
                        file_name: file_name_from_path(lp),
                    }
                };
                mouse_area(card)
                    .interaction(iced::mouse::Interaction::Pointer)
                    .on_press(msg)
                    .into()
            } else {
                card.into()
            };
        }

        let card = container(stack)
            .width(Length::Fixed(card_w))
            .height(Length::Fixed(card_h))
            .clip(true)
            .style(media_card_frame_style);

        let clickable_card: Element<'a, Message> = if is_ready
            && let Some(ref lp) = media.local_path
        {
            let msg = if is_video {
                Message::OpenVideoModal {
                    local_path: lp.clone(),
                    caption: caption.map(ToOwned::to_owned),
                    is_gif: media.is_gif,
                }
            } else {
                Message::OpenMediaLightbox {
                    local_path: lp.clone(),
                    caption: caption.map(ToOwned::to_owned),
                    file_name: file_name_from_path(lp),
                }
            };
            mouse_area(card)
                .interaction(iced::mouse::Interaction::Pointer)
                .on_press(msg)
                .into()
        } else {
            card.into()
        };

        let caption_row = row![
            text(caption.unwrap_or_default())
                .size(13.5)
                .color(self.palette().text_primary)
                .width(Length::Fill),
            meta_inline,
        ]
        .spacing(8)
        .align_y(Alignment::End)
        .width(Length::Fixed(card_w));

        column![clickable_card, container(caption_row).padding([4, 6])]
            .spacing(2)
            .into()
    }

    fn view_media_state_overlay<'a>(
        &'a self,
        msg: &'a ChatMessage,
        media: &'a MessageMediaInfo,
        is_video: bool,
    ) -> Option<Element<'a, Message>> {
        let content: Element<'a, Message> = match &media.download_state {
            MediaDownloadState::Ready => {
                if is_video && let Some(ref lp) = media.local_path {
                    button(
                        container(icons::icon(icons::PLAY, 26.0, Color::WHITE))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .on_press(Message::OpenVideoModal {
                        local_path: lp.clone(),
                        caption: media
                            .caption
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned),
                        is_gif: media.is_gif,
                    })
                    .width(Length::Fixed(54.0))
                    .height(Length::Fixed(54.0))
                    .padding(0)
                    .style(media_play_circle_button_style)
                    .into()
                } else {
                    return None;
                }
            }
            MediaDownloadState::NotDownloaded => {
                let mut inner = column![icons::icon(icons::DOWNLOAD, 20.0, Color::WHITE)]
                    .spacing(2)
                    .align_x(Alignment::Center);
                if let Some(len) = media.file_length
                    && len > 0
                {
                    inner = inner.push(
                        text(format_file_size(len))
                            .size(9.5)
                            .color(Color::WHITE),
                    );
                }
                button(
                    container(inner)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::DownloadMedia(msg.id.clone()))
                .width(Length::Fixed(58.0))
                .height(Length::Fixed(58.0))
                .padding(0)
                .style(media_play_circle_button_style)
                .into()
            }
            MediaDownloadState::Downloading => container(
                text("Baixando...").size(11.5).color(Color::WHITE),
            )
            .padding([6, 12])
            .style(media_badge_pill_style)
            .into(),
            MediaDownloadState::NeedsPhoneSync => button(
                row![
                    icons::icon(icons::HISTORY, 14.0, Color::WHITE),
                    text("Carregar do celular").size(11.5).color(Color::WHITE),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::RequestOldMedia(msg.id.clone()))
            .padding([7, 12])
            .style(media_pill_overlay_button_style)
            .into(),
            MediaDownloadState::Failed(_) => button(
                row![
                    icons::icon(icons::RETRY, 14.0, Color::WHITE),
                    text("Tentar novamente").size(11.5).color(Color::WHITE),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::DownloadMedia(msg.id.clone()))
            .padding([7, 12])
            .style(media_pill_overlay_button_style)
            .into(),
        };

        Some(
            container(content)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28))),
                    ..Default::default()
                })
                .into(),
        )
    }

    fn view_attach_dropdown(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let menu = container(
            column![
                menu_action_item(
                    icons::IMAGE,
                    "Foto ou vídeo",
                    pal.text_primary,
                    Message::PickMediaFile { sticker: false },
                ),
                menu_action_item(
                    icons::DOCUMENT,
                    "Documento",
                    pal.text_primary,
                    Message::PickDocumentFile,
                ),
                menu_action_item(
                    icons::STICKER,
                    "Figurinha",
                    pal.text_primary,
                    Message::PickMediaFile { sticker: true },
                ),
                menu_action_item(
                    icons::POLL,
                    "Enquete",
                    WA_GREEN,
                    Message::OpenCreatePollModal,
                ),
            ]
            .spacing(2)
            .padding(6),
        )
        .width(Length::Fixed(196.0))
        .style(menu_card_style);

        container(menu)
            .padding(iced::Padding {
                top: 0.0,
                right: 0.0,
                bottom: 68.0,
                left: 434.0,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Start)
            .align_y(Alignment::End)
            .into()
    }

    fn view_send_preview_modal<'a>(&'a self, preview: &'a SendPreviewState) -> Element<'a, Message> {
        let title = match preview.kind {
            SendPreviewKind::Image => "Enviar imagem",
            SendPreviewKind::Video => "Enviar vídeo",
            SendPreviewKind::Sticker => "Enviar figurinha",
            SendPreviewKind::Document => "Enviar documento",
        };

        let header = row![
            button(icons::icon(icons::CLOSE, 18.0, self.palette().text_muted))
                .on_press(Message::CancelSendPreview)
                .padding(4)
                .style(icon_ghost_button_style),
            text(title).size(16).color(self.palette().text_primary).width(Length::Fill),
            text(format_file_size(preview.file_size))
                .size(11.5)
                .color(self.palette().text_muted),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        let visual_area: Element<'a, Message> = if preview.kind == SendPreviewKind::Document {
            let badge = document_badge_info(&preview.file_name);
            let badge_color = badge.color;
            container(
                row![
                    container(text(badge.label).size(13.0).color(Color::WHITE))
                        .width(Length::Fixed(56.0))
                        .height(Length::Fixed(64.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| doc_badge_style(badge_color)),
                    column![
                        text(truncate_chars(&preview.file_name, 38))
                            .size(14.5)
                            .color(self.palette().text_primary),
                        text(format_file_size(preview.file_size))
                            .size(12)
                            .color(self.palette().text_muted),
                    ]
                    .spacing(4)
                    .width(Length::Fill),
                ]
                .spacing(16)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([24, 20])
            .style(media_placeholder_bg_style)
            .into()
        } else if let Some(ref handle) = preview.preview_handle {
            let max_size = if preview.kind == SendPreviewKind::Sticker {
                220.0
            } else {
                320.0
            };
            container(
                image(handle.clone())
                    .width(Length::Fill)
                    .height(Length::Fixed(max_size))
                    .content_fit(ContentFit::Contain),
            )
            .width(Length::Fill)
            .padding(8)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(media_placeholder_bg_style)
            .into()
        } else {
            container(
                column![
                    icons::icon(
                        if preview.kind == SendPreviewKind::Video {
                            icons::VIDEO
                        } else {
                            icons::IMAGE
                        },
                        44.0,
                        ACCENT_BRIGHT,
                    ),
                    text(truncate_chars(&preview.file_name, 42))
                        .size(13.5)
                        .color(self.palette().text_primary),
                    text(format_file_size(preview.file_size))
                        .size(11.5)
                        .color(self.palette().text_muted),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fixed(180.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(media_placeholder_bg_style)
            .into()
        };

        let mut body = column![header, visual_area].spacing(14);

        if preview.kind == SendPreviewKind::Video {
            body = body.push(
                checkbox(preview.gif_playback)
                    .label("Enviar como GIF")
                    .on_toggle(Message::SendPreviewToggleGif)
                    .size(16)
                    .text_size(13),
            );
        }

        let mut footer_row = row![].spacing(10).align_y(Alignment::Center);
        if preview.kind != SendPreviewKind::Sticker {
            footer_row = footer_row.push(
                text_input("Adicionar legenda...", &preview.caption)
                    .on_input(Message::SendPreviewCaptionChanged)
                    .on_submit(Message::ConfirmSendPreview)
                    .padding([9, 14])
                    .size(13.5)
                    .style(pill_input_style)
                    .width(Length::Fill),
            );
        } else {
            footer_row = footer_row.push(Space::new().width(Length::Fill));
        }

        footer_row = footer_row.push(
            button(
                row![
                    icons::icon(icons::SEND, 16.0, Color::BLACK),
                    text("Enviar").size(13).color(Color::BLACK),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ConfirmSendPreview)
            .padding([9, 18])
            .style(accent_pill_button_style),
        );

        body = body.push(footer_row);

        let card = container(body)
            .width(Length::Fixed(480.0))
            .padding(20)
            .style(modal_card_style);

        let backdrop = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(BG_BACKDROP)),
                    ..Default::default()
                }),
        )
        .on_press(Message::CancelSendPreview);

        let centered_card = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(backdrop)
            .push(centered_card)
            .into()
    }

    fn view_media_lightbox<'a>(&'a self, lb: &'a MediaLightboxState) -> Element<'a, Message> {
        let backdrop = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(BG_LIGHTBOX)),
                    ..Default::default()
                }),
        )
        .on_press(Message::CloseMediaLightbox);

        let gallery_count = lb.gallery.len();
        let zoom_label = format!("{:.1}x", lb.zoom);
        let mut top_bar = row![
            text(truncate_chars(&lb.file_name, 42))
                .size(14.5)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .padding([14, 24]);

        if gallery_count > 1 {
            top_bar = top_bar.push(
                container(
                    text(format!("{} / {}", lb.gallery_idx + 1, gallery_count))
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                )
                .padding([5, 10])
                .style(media_badge_pill_style),
            );
        }

        if lb.zoom > 1.05 {
            top_bar = top_bar.push(
                button(icons::icon(icons::ZOOM_OUT, 16.0, TEXT_PRIMARY))
                    .on_press(Message::LightboxZoomOut)
                    .padding([7, 10])
                    .style(secondary_pill_button_style),
            );
        }

        top_bar = top_bar
            .push(
                button(
                    row![
                        icons::icon(icons::ZOOM_IN, 15.0, TEXT_PRIMARY),
                        text(zoom_label).size(12.5).color(TEXT_PRIMARY),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::LightboxToggleZoom)
                .padding([7, 12])
                .style(secondary_pill_button_style),
            )
            .push(
                button(
                    row![
                        icons::icon(icons::SAVE, 15.0, TEXT_PRIMARY),
                        text("Salvar como...").size(12.5).color(TEXT_PRIMARY),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::SaveMediaAs {
                    source_path: lb.local_path.clone(),
                    file_name: lb.file_name.clone(),
                })
                .padding([7, 14])
                .style(secondary_pill_button_style),
            )
            .push(
                button(
                    container(icons::icon(icons::CLOSE, 22.0, TEXT_PRIMARY))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::CloseMediaLightbox)
                .width(Length::Fixed(38.0))
                .height(Length::Fixed(38.0))
                .padding(0)
                .style(icon_ghost_button_style),
            );

        let img_center: Element<'a, Message> = if lb.zoom > 1.05 {
            let scaled_w = 900.0 * lb.zoom;
            let scaled_h = 620.0 * lb.zoom;
            scrollable(
                container(
                    mouse_area(
                        image(lb.handle.clone())
                            .width(Length::Fixed(scaled_w))
                            .height(Length::Fixed(scaled_h))
                            .content_fit(ContentFit::Contain),
                    )
                    .on_press(Message::LightboxToggleZoom),
                )
                .padding(16)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .direction(scrollable::Direction::Both {
                vertical: scrollable::Scrollbar::new().width(6).scroller_width(6),
                horizontal: scrollable::Scrollbar::new().width(6).scroller_width(6),
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            mouse_area(
                image(lb.handle.clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Contain),
            )
            .on_press(Message::LightboxToggleZoom)
            .into()
        };

        let center_body: Element<'a, Message> = if gallery_count > 1 {
            row![
                button(
                    container(icons::icon(icons::CHEVRON_LEFT, 26.0, Color::WHITE))
                        .width(Length::Fixed(46.0))
                        .height(Length::Fixed(46.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(media_circle_overlay_style),
                )
                .on_press(Message::LightboxPrev)
                .padding(0)
                .style(icon_ghost_button_style),
                container(img_center)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                button(
                    container(icons::icon(icons::CHEVRON_RIGHT, 26.0, Color::WHITE))
                        .width(Length::Fixed(46.0))
                        .height(Length::Fixed(46.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(media_circle_overlay_style),
                )
                .on_press(Message::LightboxNext)
                .padding(0)
                .style(icon_ghost_button_style),
            ]
            .spacing(12)
            .padding([0, 18])
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            container(img_center)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([8, 36])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        };

        let mut fg = column![top_bar, center_body]
            .width(Length::Fill)
            .height(Length::Fill);

        if let Some(ref cap) = lb.caption
            && !cap.trim().is_empty()
        {
            fg = fg.push(
                container(text(cap.as_str()).size(13.5).color(TEXT_PRIMARY))
                    .width(Length::Fill)
                    .padding([12, 32])
                    .align_x(Alignment::Center),
            );
        }

        Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(backdrop)
            .push(fg)
            .into()
    }

    fn view_video_modal<'a>(&'a self, modal: &'a VideoModalState) -> Element<'a, Message> {
        let backdrop = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(BG_LIGHTBOX)),
                    ..Default::default()
                }),
        )
        .on_press(Message::CloseVideoModal);

        let is_playing = modal.player.is_playing();
        let is_muted = modal.player.is_muted();
        let has_audio = modal.player.has_audio();
        let vol = modal.player.volume();
        let pos = modal.player.position_secs();
        let dur = modal.player.duration_secs();
        let slider_max = dur.max(0.001);
        let slider_val = pos.clamp(0.0, slider_max);

        let mut top_title = row![
            text(truncate_chars(&modal.file_name, 48))
                .size(14.5)
                .color(TEXT_PRIMARY),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);
        if modal.is_gif || modal.player.is_gif() {
            top_title = top_title.push(
                container(text("GIF").size(10.5).color(Color::WHITE))
                    .padding([2, 6])
                    .style(media_badge_pill_style),
            );
        }

        let top_bar = row![
            top_title,
            button(
                row![
                    icons::icon(icons::SAVE, 15.0, TEXT_PRIMARY),
                    text("Salvar como...").size(12.5).color(TEXT_PRIMARY),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SaveMediaAs {
                source_path: modal.local_path.clone(),
                file_name: modal.file_name.clone(),
            })
            .padding([7, 14])
            .style(secondary_pill_button_style),
            button(
                container(icons::icon(icons::CLOSE, 22.0, TEXT_PRIMARY))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .on_press(Message::CloseVideoModal)
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(38.0))
            .padding(0)
            .style(icon_ghost_button_style),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .padding([14, 24]);

        let frame_visual: Element<'a, Message> = if let Some(ref handle) = modal.current_frame {
            image(handle.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Contain)
                .into()
        } else {
            container(
                column![
                    icons::icon(icons::VIDEO, 44.0, TEXT_MUTED),
                    text("Carregando vídeo...").size(13).color(TEXT_MUTED),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        };

        let mut video_stack = Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(frame_visual);

        if !is_playing {
            video_stack = video_stack.push(
                container(
                    container(icons::icon(icons::PLAY, 32.0, Color::WHITE))
                        .width(Length::Fixed(64.0))
                        .height(Length::Fixed(64.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(media_circle_overlay_style),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            );
        }

        let clickable_video = mouse_area(video_stack)
            .interaction(iced::mouse::Interaction::Pointer)
            .on_press(Message::VideoTogglePlay);

        let time_label = format!(
            "{} / {}",
            format_media_duration(pos.max(0.0) as u32),
            format_media_duration(dur.max(0.0) as u32),
        );

        let controls_bar = container(
            row![
                button(
                    container(icons::icon(
                        if is_playing { icons::PAUSE } else { icons::PLAY },
                        20.0,
                        Color::WHITE,
                    ))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::VideoTogglePlay)
                .width(Length::Fixed(36.0))
                .height(Length::Fixed(36.0))
                .padding(0)
                .style(icon_ghost_button_style),
                slider(0.0..=slider_max, slider_val, Message::VideoSeek)
                    .step(0.1)
                    .width(Length::Fill)
                    .style(video_slider_style),
                text(time_label)
                    .size(12)
                    .color(TEXT_MUTED)
                    .wrapping(text::Wrapping::None),
                button(
                    container(icons::icon(
                        if is_muted || !has_audio {
                            icons::MUTE
                        } else {
                            icons::VOLUME
                        },
                        18.0,
                        if has_audio { TEXT_PRIMARY } else { TEXT_SUBTLE },
                    ))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::VideoToggleMute)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(icon_ghost_button_style),
                slider(
                    0.0..=1.0,
                    if is_muted || !has_audio { 0.0 } else { vol },
                    Message::VideoVolumeChanged,
                )
                .step(0.05_f32)
                .width(Length::Fixed(78.0))
                .style(video_slider_style),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .width(Length::Fixed(720.0))
        .padding([10, 16])
        .style(modal_card_style);

        let mut fg = column![
            top_bar,
            container(clickable_video)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([8, 40])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center);

        if let Some(ref cap) = modal.caption
            && !cap.trim().is_empty()
        {
            fg = fg.push(
                container(text(cap.as_str()).size(13.5).color(TEXT_PRIMARY))
                    .width(Length::Fill)
                    .padding([4, 32])
                    .align_x(Alignment::Center),
            );
        }

        fg = fg.push(
            container(controls_bar)
                .padding([12, 24])
                .align_x(Alignment::Center),
        );

        Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(backdrop)
            .push(fg)
            .into()
    }

    fn active_activity_label(
        &self,
        chat_jid: &str,
        is_group: bool,
        compact: bool,
    ) -> Option<String> {
        let expired = self
            .typing_expiry
            .get(chat_jid)
            .is_none_or(|exp| *exp <= Instant::now());
        if expired {
            return None;
        }
        match self.presences.get(chat_jid) {
            Some(ChatPresenceStatus::Typing(sender)) => {
                if is_group {
                    if let Some(name) = sender
                        .as_deref()
                        .filter(|s| !s.trim().is_empty() && !s.contains("@lid"))
                    {
                        if compact {
                            Some(format!("{name}: digitando..."))
                        } else {
                            Some(format!("{name} está digitando..."))
                        }
                    } else if compact {
                        Some("Alguém: digitando...".to_string())
                    } else {
                        Some("Alguém está digitando...".to_string())
                    }
                } else {
                    Some("digitando...".to_string())
                }
            }
            Some(ChatPresenceStatus::Recording(sender)) => {
                if is_group {
                    if let Some(name) = sender
                        .as_deref()
                        .filter(|s| !s.trim().is_empty() && !s.contains("@lid"))
                    {
                        if compact {
                            Some(format!("{name}: gravando áudio..."))
                        } else {
                            Some(format!("{name} está gravando áudio..."))
                        }
                    } else if compact {
                        Some("Alguém: gravando áudio...".to_string())
                    } else {
                        Some("Alguém está gravando áudio...".to_string())
                    }
                } else {
                    Some("gravando áudio...".to_string())
                }
            }
            _ => None,
        }
    }

    fn header_subtitle_info(
        &self,
        chat_jid: &str,
        chat_meta: Option<&Chat>,
        is_group: bool,
    ) -> Option<(String, bool)> {
        if let Some(activity) = self.active_activity_label(chat_jid, is_group, false) {
            return Some((activity, true));
        }
        if !is_group
            && !chat_jid.ends_with("@newsletter")
            && let Some(status) = self.presences.get(chat_jid)
        {
            match status {
                ChatPresenceStatus::Online => return Some(("online".to_string(), true)),
                ChatPresenceStatus::Offline(Some(ts)) => {
                    let formatted = format_last_seen_pt(*ts);
                    if !formatted.is_empty() {
                        return Some((formatted, false));
                    }
                }
                _ => {}
            }
        }
        chat_meta.and_then(chat_subtitle).map(|s| (s, false))
    }

    fn view_recording_bar(&self, rec: &VoiceRecorder) -> Element<'_, Message> {
        let elapsed = rec.elapsed_secs();
        let dot_bright = (elapsed * 2.0) as u64 % 2 == 0;
        let dot_color = if dot_bright {
            DANGER
        } else {
            Color::from_rgba(0.945, 0.361, 0.427, 0.35)
        };

        let raw_levels = rec.recent_levels();
        let bar_count = 24usize;
        let mut bars_row = row![].spacing(2).align_y(Alignment::Center);
        let levels: Vec<u8> = if raw_levels.is_empty() {
            vec![12; bar_count]
        } else if raw_levels.len() >= bar_count {
            raw_levels[raw_levels.len() - bar_count..].to_vec()
        } else {
            let mut v = vec![10; bar_count - raw_levels.len()];
            v.extend_from_slice(&raw_levels);
            v
        };
        for lvl in levels {
            let h = 4.0 + (lvl.min(100) as f32 / 100.0) * 18.0;
            bars_row = bars_row.push(
                container(Space::new().width(Length::Fixed(3.0)).height(Length::Fixed(h))).style(
                    |_| container::Style {
                        background: Some(Background::Color(ACCENT_BRIGHT)),
                        border: Border {
                            radius: 1.5.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
            );
        }

        container(
            row![
                button(
                    container(icons::icon(icons::TRASH, 18.0, DANGER))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::CancelVoiceRecording)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .padding(0)
                .style(icon_ghost_button_style),
                container(Space::new().width(10.0).height(10.0)).style(move |_| container::Style {
                    background: Some(Background::Color(dot_color)),
                    border: Border {
                        radius: 5.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                text(format_media_duration(elapsed.max(0.0) as u32))
                    .size(13.5)
                    .color(self.palette().text_primary)
                    .wrapping(text::Wrapping::None),
                container(bars_row)
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                button(
                    container(icons::icon(icons::SEND, 17.0, Color::BLACK))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::FinishVoiceRecording)
                .width(Length::Fixed(36.0))
                .height(Length::Fixed(36.0))
                .padding(0)
                .style(|_, status| accent_circle_button_style(18.0, status)),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([4, 6])
        .width(Length::Fill)
        .style(composer_pill_style)
        .into()
    }

    fn view_audio_content<'a>(
        &'a self,
        msg: &'a ChatMessage,
        media: &'a MessageMediaInfo,
        meta_inline: row::Row<'a, Message>,
    ) -> Element<'a, Message> {
        let is_active = self
            .audio_player
            .as_ref()
            .is_some_and(|a| a.chat_jid == msg.chat_jid && a.message_id == msg.id);
        let is_playing = is_active
            && self
                .audio_player
                .as_ref()
                .is_some_and(|a| a.player.is_playing());
        let active_pos = if is_active {
            self.audio_player
                .as_ref()
                .map(|a| a.player.position_secs())
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let active_dur = if is_active {
            self.audio_player
                .as_ref()
                .map(|a| a.player.duration_secs())
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let speed = if is_active {
            self.audio_player.as_ref().map(|a| a.speed).unwrap_or(1.0)
        } else {
            1.0
        };

        let dur_display = if active_dur > 0.0 {
            active_dur
        } else {
            media.duration_secs.unwrap_or(0) as f64
        };
        let progress = if is_active && dur_display > 0.0 {
            (active_pos / dur_display).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let bars = waveform_bars_for_audio(media.waveform.as_deref(), &msg.id, AUDIO_WAVEFORM_BARS);
        let bar_count = bars.len();
        let is_ready = media.download_state == MediaDownloadState::Ready
            && media.local_path.as_deref().is_some();

        let mut waveform_row = row![].spacing(0).align_y(Alignment::Center);
        for (idx, level) in bars.into_iter().enumerate() {
            let played = is_ready && progress > 0.0 && ((idx as f64 + 0.5) / bar_count as f64) <= progress;
            let bar_color = if played {
                WA_GREEN
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.30)
            };
            let h = 4.0 + (level.min(100) as f32 / 100.0) * 20.0;
            let bar_visual = container(
                container(Space::new().width(Length::Fixed(3.0)).height(Length::Fixed(h))).style(
                    move |_| container::Style {
                        background: Some(Background::Color(bar_color)),
                        border: Border {
                            radius: 1.5.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
            )
            .width(Length::Fixed(5.0))
            .height(Length::Fixed(26.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

            if is_ready && let Some(ref lp) = media.local_path {
                let frac = (idx as f64 + 0.5) / bar_count as f64;
                waveform_row = waveform_row.push(
                    mouse_area(bar_visual)
                        .interaction(iced::mouse::Interaction::Pointer)
                        .on_press(Message::AudioSeek {
                            message_id: msg.id.clone(),
                            local_path: lp.clone(),
                            duration_secs: media.duration_secs,
                            fraction: frac,
                        }),
                );
            } else {
                waveform_row = waveform_row.push(bar_visual);
            }
        }

        let lead_btn: Element<'a, Message> = match &media.download_state {
            MediaDownloadState::Ready => {
                if let Some(ref lp) = media.local_path {
                    button(
                        container(icons::icon(
                            if is_playing { icons::PAUSE } else { icons::PLAY },
                            19.0,
                            Color::WHITE,
                        ))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::AudioTogglePlay {
                        message_id: msg.id.clone(),
                        local_path: lp.clone(),
                        duration_secs: media.duration_secs,
                        from_me: msg.from_me,
                        sender_jid: msg.sender.clone(),
                    })
                    .width(Length::Fixed(38.0))
                    .height(Length::Fixed(38.0))
                    .padding(0)
                    .style(wa_green_circle_button_style)
                    .into()
                } else {
                    button(
                        container(icons::icon(icons::DOWNLOAD, 18.0, Color::WHITE))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .on_press(Message::DownloadMedia(msg.id.clone()))
                    .width(Length::Fixed(38.0))
                    .height(Length::Fixed(38.0))
                    .padding(0)
                    .style(media_play_circle_button_style)
                    .into()
                }
            }
            MediaDownloadState::NotDownloaded | MediaDownloadState::Failed(_) => button(
                container(icons::icon(
                    if matches!(media.download_state, MediaDownloadState::Failed(_)) {
                        icons::RETRY
                    } else {
                        icons::DOWNLOAD
                    },
                    18.0,
                    Color::WHITE,
                ))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::DownloadMedia(msg.id.clone()))
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(38.0))
            .padding(0)
            .style(media_play_circle_button_style)
            .into(),
            MediaDownloadState::Downloading => container(icons::icon(icons::CLOCK, 18.0, self.palette().text_muted))
                .width(Length::Fixed(38.0))
                .height(Length::Fixed(38.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(media_circle_overlay_style)
                .into(),
            MediaDownloadState::NeedsPhoneSync => button(
                container(icons::icon(icons::HISTORY, 18.0, Color::WHITE))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .on_press(Message::RequestOldMedia(msg.id.clone()))
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(38.0))
            .padding(0)
            .style(media_play_circle_button_style)
            .into(),
        };

        let mic_dot_color = if msg.status == MessageReceiptStatus::Played
            || self.played_audio_ids.contains(&msg.id)
        {
            RECEIPT_BLUE
        } else {
            ACCENT_BRIGHT
        };
        let avatar_inner: Element<'a, Message> = if msg.from_me {
            self.view_own_avatar_circle(38.0)
        } else {
            self.view_avatar(&msg.sender, &msg.sender_name, false, 38.0, true)
        };
        let avatar_with_mic = Stack::new()
            .width(Length::Fixed(40.0))
            .height(Length::Fixed(40.0))
            .push(avatar_inner)
            .push(
                container(
                    container(icons::icon(icons::MIC, 9.0, Color::WHITE))
                        .width(Length::Fixed(16.0))
                        .height(Length::Fixed(16.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| container::Style {
                            background: Some(Background::Color(mic_dot_color)),
                            border: Border {
                                color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                                width: 1.0,
                                radius: 8.0.into(),
                            },
                            ..Default::default()
                        }),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(Alignment::End),
            );

        let mut top_row = row![avatar_with_mic, lead_btn, waveform_row]
            .spacing(6)
            .align_y(Alignment::Center);

        if is_ready {
            let speed_label = format_audio_speed_label(speed);
            let mut speed_btn = button(
                text(speed_label)
                    .size(10.5)
                    .color(if is_active {
                        Color::WHITE
                    } else {
                        self.palette().text_muted
                    })
                    .wrapping(text::Wrapping::None),
            )
            .padding([3, 7])
            .style(if is_active {
                audio_speed_active_button_style
            } else {
                secondary_pill_button_style
            });
            if is_active {
                speed_btn = speed_btn.on_press(Message::AudioCycleSpeed {
                    message_id: msg.id.clone(),
                });
            }
            top_row = top_row.push(speed_btn);
        }

        let time_readout = if is_active && (is_playing || active_pos > 0.05) {
            format_media_duration(active_pos.max(0.0) as u32)
        } else if dur_display > 0.0 {
            format_media_duration(dur_display as u32)
        } else if let Some(len) = media.file_length
            && len > 0
        {
            format_file_size(len)
        } else {
            "0:00".to_string()
        };

        let state_hint: Option<&'static str> = match media.download_state {
            MediaDownloadState::Downloading => Some("Baixando..."),
            MediaDownloadState::NeedsPhoneSync => Some("Carregar do celular"),
            MediaDownloadState::Failed(_) => Some("Tentar novamente"),
            _ => None,
        };

        let mut bottom_row = row![
            text(time_readout)
                .size(10.5)
                .color(self.palette().text_muted)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        if let Some(hint) = state_hint {
            bottom_row = bottom_row.push(
                text(hint)
                    .size(10.0)
                    .color(self.palette().text_subtle)
                    .wrapping(text::Wrapping::None),
            );
        }
        bottom_row = bottom_row.push(Space::new().width(Length::Fill));
        bottom_row = bottom_row.push(meta_inline);

        column![top_row, bottom_row]
            .spacing(4)
            .width(Length::Fixed(292.0))
            .into()
    }

    fn view_document_content<'a>(
        &'a self,
        msg: &'a ChatMessage,
        media: &'a MessageMediaInfo,
        meta_inline: row::Row<'a, Message>,
        avail_width: f32,
    ) -> Element<'a, Message> {
        let fallback_name = msg
            .body
            .strip_prefix("[Documento]")
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let file_name = media
            .file_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(fallback_name)
            .unwrap_or("Documento");
        let badge = document_badge_info(file_name);
        let badge_color = badge.color;

        let mut sub_parts = vec![badge.label.clone()];
        if let Some(len) = media.file_length
            && len > 0
        {
            sub_parts.push(format_file_size(len));
        }

        let card_width = avail_width.clamp(220.0, 292.0);
        let doc_card = container(
            row![
                container(text(badge.label).size(11.0).color(Color::WHITE))
                    .width(Length::Fixed(42.0))
                    .height(Length::Fixed(46.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |_| doc_badge_style(badge_color)),
                column![
                    text(truncate_chars(file_name, 30))
                        .size(13.0)
                        .color(self.palette().text_primary),
                    text(sub_parts.join(" · "))
                        .size(11.0)
                        .color(self.palette().text_muted)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(if msg.from_me {
                self.palette().bg_quote_out
            } else {
                self.palette().bg_quote_in
            })),
            border: Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        });

        let mut actions = row![].spacing(6).align_y(Alignment::Center);
        match &media.download_state {
            MediaDownloadState::Ready => {
                if let Some(ref lp) = media.local_path {
                    actions = actions
                        .push(
                            button(text("Abrir").size(11.5).color(Color::BLACK))
                                .on_press(Message::OpenDocumentFile(lp.clone()))
                                .padding([4, 12])
                                .style(accent_pill_button_style),
                        )
                        .push(
                            button(
                                row![
                                    icons::icon(icons::SAVE, 13.0, self.palette().text_primary),
                                    text("Salvar como").size(11.5).color(self.palette().text_primary),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .on_press(Message::SaveMediaAs {
                                source_path: lp.clone(),
                                file_name: file_name.to_string(),
                            })
                            .padding([4, 10])
                            .style(secondary_pill_button_style),
                        );
                }
            }
            MediaDownloadState::NotDownloaded => {
                actions = actions.push(
                    button(
                        row![
                            icons::icon(icons::DOWNLOAD, 13.0, Color::BLACK),
                            text("Baixar").size(11.5).color(Color::BLACK),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::DownloadMedia(msg.id.clone()))
                    .padding([4, 12])
                    .style(accent_pill_button_style),
                );
            }
            MediaDownloadState::Downloading => {
                actions = actions.push(
                    text("Baixando...")
                        .size(11.5)
                        .color(self.palette().text_muted),
                );
            }
            MediaDownloadState::NeedsPhoneSync => {
                actions = actions.push(
                    button(
                        row![
                            icons::icon(icons::HISTORY, 13.0, self.palette().text_primary),
                            text("Carregar do celular").size(11.5).color(self.palette().text_primary),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::RequestOldMedia(msg.id.clone()))
                    .padding([4, 10])
                    .style(secondary_pill_button_style),
                );
            }
            MediaDownloadState::Failed(_) => {
                actions = actions.push(
                    button(
                        row![
                            icons::icon(icons::RETRY, 13.0, self.palette().text_primary),
                            text("Tentar novamente").size(11.5).color(self.palette().text_primary),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::DownloadMedia(msg.id.clone()))
                    .padding([4, 10])
                    .style(secondary_pill_button_style),
                );
            }
        }

        let mut col = column![doc_card].spacing(6).width(Length::Fixed(card_width));

        if let Some(cap) = media
            .caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != file_name)
        {
            col = col.push(text(cap).size(13.0).color(self.palette().text_primary));
        }

        col = col.push(
            row![actions, Space::new().width(Length::Fill), meta_inline]
                .spacing(8)
                .align_y(Alignment::Center)
                .width(Length::Fill),
        );

        col.into()
    }

    fn view_quick_reaction_bar<'a>(&self, msg: &'a ChatMessage) -> Element<'a, Message> {
        let mut r = row![icons::icon(icons::SMILE, 15.0, self.palette().text_subtle)]
            .spacing(2)
            .align_y(Alignment::Center);
        for emoji in QUICK_REACTIONS {
            let active = msg
                .reactions
                .iter()
                .any(|item| item.reacted_by_me && item.emoji == emoji);
            r = r.push(
                button(text(emoji).size(17))
                    .on_press(Message::ToggleReaction {
                        message_id: msg.id.clone(),
                        emoji: emoji.to_string(),
                    })
                    .padding([4, 6])
                    .style(move |theme, status| quick_reaction_button_style(theme, active, status)),
            );
        }
        container(r)
            .width(Length::Fill)
            .padding([2, 2])
            .align_x(Alignment::Center)
            .into()
    }

    fn view_reaction_pills<'a>(&self, msg: &'a ChatMessage) -> Element<'a, Message> {
        let mut pills = row![].spacing(4).align_y(Alignment::Center);
        for reaction in &msg.reactions {
            let active = reaction.reacted_by_me;
            let label = if reaction.count > 1 {
                format!("{} {}", reaction.emoji, reaction.count)
            } else {
                reaction.emoji.clone()
            };
            pills = pills.push(
                button(text(label).size(12.0).color(self.palette().text_primary))
                    .on_press(Message::ToggleReaction {
                        message_id: msg.id.clone(),
                        emoji: reaction.emoji.clone(),
                    })
                    .padding([2, 7])
                    .style(move |theme, status| reaction_pill_button_style(theme, active, status)),
            );
        }
        pills.into()
    }

    fn view_static_wallpaper(&self) -> Element<'_, Message> {
        let dot_color = if self.settings.theme_light {
            Color::from_rgba(0.0, 0.0, 0.0, 0.045)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.03)
        };
        let mut grid = column![].spacing(46).padding(24).width(Length::Fill);
        for row_idx in 0..16 {
            let mut r = row![].spacing(56).width(Length::Fill);
            if row_idx % 2 == 1 {
                r = r.push(Space::new().width(28.0));
            }
            for _ in 0..14 {
                r = r.push(
                    container(Space::new().width(4.0).height(4.0)).style(move |_| {
                        container::Style {
                            background: Some(Background::Color(dot_color)),
                            border: Border {
                                radius: 2.0.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        }
                    }),
                );
            }
            grid = grid.push(r);
        }
        container(grid)
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true)
            .into()
    }

    fn view_formatted_message_text<'a>(&'a self, body: &str) -> Element<'a, Message> {
        let pal = self.palette();
        let font_size = scaled_font_size(14.0, self.settings.font_scale);
        let code_size = scaled_font_size(12.5, self.settings.font_scale);
        let segments = formatting::parse_whatsapp_formatting(body);
        if segments.is_empty() {
            return text(body.to_string()).size(font_size).color(pal.text_primary).into();
        }
        let mut spans = Vec::with_capacity(segments.len());
        for seg in segments {
            match seg {
                TextSegment::Plain(s) => {
                    spans.push(span(s).size(font_size).color(pal.text_primary));
                }
                TextSegment::Bold(s) => {
                    spans.push(
                        span(s)
                            .size(font_size)
                            .color(pal.text_primary)
                            .font(Font {
                                weight: font::Weight::Bold,
                                ..Font::DEFAULT
                            }),
                    );
                }
                TextSegment::Italic(s) => {
                    spans.push(
                        span(s)
                            .size(font_size)
                            .color(pal.text_primary)
                            .font(Font {
                                style: font::Style::Italic,
                                ..Font::DEFAULT
                            }),
                    );
                }
                TextSegment::Strikethrough(s) => {
                    spans.push(
                        span(s)
                            .size(font_size)
                            .color(pal.text_muted)
                            .strikethrough(true),
                    );
                }
                TextSegment::Code(s) => {
                    spans.push(
                        span(format!(" {s} "))
                            .size(code_size)
                            .color(pal.text_primary)
                            .font(Font::MONOSPACE)
                            .background(pal.bg_code)
                            .border(Border {
                                radius: 4.0.into(),
                                ..Default::default()
                            }),
                    );
                }
                TextSegment::CodeBlock(s) => {
                    spans.push(
                        span(format!("\n{s}\n"))
                            .size(code_size)
                            .color(pal.text_primary)
                            .font(Font::MONOSPACE)
                            .background(pal.bg_code),
                    );
                }
                TextSegment::Quote(s) => {
                    spans.push(
                        span(format!("▌ {s}"))
                            .size(font_size)
                            .color(pal.text_muted)
                            .font(Font {
                                style: font::Style::Italic,
                                ..Font::DEFAULT
                            }),
                    );
                }
                TextSegment::Link(url) => {
                    let href = url.clone();
                    spans.push(
                        span(url)
                            .size(font_size)
                            .color(pal.link_color)
                            .underline(true)
                            .link(href),
                    );
                }
                TextSegment::Mention(m) => {
                    let clean = m.replace("@lid", "");
                    spans.push(
                        span(clean)
                            .size(font_size)
                            .color(ACCENT_BRIGHT)
                            .font(Font {
                                weight: font::Weight::Semibold,
                                ..Font::DEFAULT
                            }),
                    );
                }
            }
        }
        rich_text(spans).on_link_click(Message::OpenUrl).into()
    }

    fn view_link_preview_card<'a>(
        &'a self,
        preview: &'a LinkPreviewData,
        max_w: f32,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let mut info_col = column![
            text(&preview.domain).size(10.5).color(WA_GREEN),
            text(truncate_chars(&preview.title, 72))
                .size(12.5)
                .font(Font {
                    weight: font::Weight::Semibold,
                    ..Font::DEFAULT
                })
                .color(pal.text_primary),
        ]
        .spacing(2)
        .width(Length::Fill);
        if let Some(ref desc) = preview.description
            && !desc.trim().is_empty()
        {
            info_col = info_col.push(
                text(truncate_chars(desc.trim(), 110))
                    .size(11.5)
                    .color(pal.text_muted),
            );
        }

        let thumb = preview
            .image_path
            .as_deref()
            .and_then(|p| self.media_handles.get(p));
        let inner: Element<'a, Message> = if let Some(handle) = thumb {
            row![
                image(handle.clone())
                    .width(Length::Fixed(58.0))
                    .height(Length::Fixed(58.0))
                    .content_fit(ContentFit::Cover),
                info_col,
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        } else {
            info_col.into()
        };

        let card = container(inner)
            .padding(8)
            .max_width(max_w.max(200.0))
            .style(move |theme| {
                let p = palette_for(theme);
                container::Style {
                    background: Some(Background::Color(p.bg_quote_in)),
                    border: Border {
                        color: p.border_subtle,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }
            });
        mouse_area(card)
            .interaction(iced::mouse::Interaction::Pointer)
            .on_press(Message::OpenUrl(preview.url.clone()))
            .into()
    }

    fn view_picker_tray(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let tab_btn = |label: &'static str, tab: PickerTab| {
            let active = self.picker_tab == tab;
            button(text(label).size(12.5).color(if active {
                WA_GREEN
            } else {
                pal.text_muted
            }))
            .on_press(Message::SetPickerTab(tab))
            .padding([6, 12])
            .style(move |theme, status| chip_style(theme, active, status))
        };

        let header = row![
            tab_btn("Emojis", PickerTab::Emojis),
            tab_btn("Figurinhas", PickerTab::Stickers),
            Space::new().width(Length::Fill),
            button(icons::icon(icons::CLOSE, 15.0, pal.text_muted))
                .on_press(Message::TogglePickerTray)
                .padding(4)
                .style(icon_ghost_button_style),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match self.picker_tab {
            PickerTab::Emojis => {
                let search_input = container(
                    row![
                        icons::icon(icons::SEARCH, 14.0, pal.text_muted),
                        text_input("Buscar emoji...", &self.emoji_search_query)
                            .on_input(Message::EmojiSearchChanged)
                            .padding([4, 2])
                            .size(12.5)
                            .style(borderless_input_style)
                            .width(Length::Fill),
                        if !self.emoji_search_query.is_empty() {
                            Element::from(
                                button(icons::icon(icons::CLOSE, 13.0, pal.text_muted))
                                    .on_press(Message::EmojiSearchChanged(String::new()))
                                    .padding(2)
                                    .style(icon_ghost_button_style),
                            )
                        } else {
                            Element::from(Space::new().width(0.0))
                        },
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([2, 10])
                .width(Length::Fill)
                .style(search_pill_style);

                let searching = !self.emoji_search_query.trim().is_empty();
                if searching {
                    let hits = sticker_tray::search_emojis(&self.emoji_search_query);
                    let content: Element<'_, Message> = if hits.is_empty() {
                        container(
                            text("Nenhum emoji encontrado.")
                                .size(12.5)
                                .color(pal.text_muted),
                        )
                        .padding(24)
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                        .into()
                    } else {
                        let mut grid = column![].spacing(4);
                        for chunk in hits.chunks(8) {
                            let mut r = row![].spacing(4);
                            for &em in chunk {
                                r = r.push(
                                    button(
                                        container(text(em).size(20))
                                            .width(Length::Fixed(34.0))
                                            .height(Length::Fixed(34.0))
                                            .align_x(Alignment::Center)
                                            .align_y(Alignment::Center),
                                    )
                                    .on_press(Message::InsertEmoji(em))
                                    .padding(0)
                                    .style(icon_ghost_button_style),
                                );
                            }
                            grid = grid.push(r);
                        }
                        scrollable(grid)
                            .direction(thin_scrollbar_direction())
                            .style(thin_scrollable_style)
                            .height(Length::Fixed(210.0))
                            .width(Length::Fill)
                            .into()
                    };
                    column![
                        search_input,
                        text(format!("{} resultado(s)", hits.len()))
                            .size(11)
                            .color(pal.text_muted),
                        content,
                    ]
                    .spacing(6)
                    .into()
                } else {
                    let categories = sticker_tray::emoji_categories();
                    if categories.is_empty() {
                        container(
                            text("Categorias de emoji indisponíveis.")
                                .size(12.5)
                                .color(pal.text_muted),
                        )
                        .padding(24)
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                        .into()
                    } else {
                        let active_idx = self.emoji_category_idx.min(categories.len() - 1);
                        let mut cat_strip = row![].spacing(4);
                        for (idx, cat) in categories.iter().enumerate() {
                            let is_act = idx == active_idx;
                            cat_strip = cat_strip.push(
                                button(text(cat.icon).size(15))
                                    .on_press(Message::SetEmojiCategory(idx))
                                    .padding([4, 8])
                                    .style(move |theme, status| chip_style(theme, is_act, status)),
                            );
                        }
                        let mut grid = column![].spacing(4);
                        for chunk in categories[active_idx].emojis.chunks(8) {
                            let mut r = row![].spacing(4);
                            for &em in chunk {
                                r = r.push(
                                    button(
                                        container(text(em).size(20))
                                            .width(Length::Fixed(34.0))
                                            .height(Length::Fixed(34.0))
                                            .align_x(Alignment::Center)
                                            .align_y(Alignment::Center),
                                    )
                                    .on_press(Message::InsertEmoji(em))
                                    .padding(0)
                                    .style(icon_ghost_button_style),
                                );
                            }
                            grid = grid.push(r);
                        }
                        column![
                            search_input,
                            cat_strip,
                            text(categories[active_idx].label)
                                .size(11)
                                .color(pal.text_muted),
                            scrollable(grid)
                                .direction(thin_scrollbar_direction())
                                .style(thin_scrollable_style)
                                .height(Length::Fixed(182.0))
                                .width(Length::Fill),
                        ]
                        .spacing(6)
                        .into()
                    }
                }
            }
            PickerTab::Stickers => {
                if self.recent_stickers.is_empty() {
                    container(
                        text("Nenhuma figurinha recente encontrada.")
                            .size(12.5)
                            .color(pal.text_muted),
                    )
                    .padding(24)
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .into()
                } else {
                    let mut grid = column![].spacing(8);
                    for chunk in self.recent_stickers.chunks(4) {
                        let mut r = row![].spacing(8);
                        for item in chunk {
                            let thumb_el: Element<'_, Message> =
                                if let Some(handle) = self.media_handles.get(&item.local_path) {
                                    image(handle.clone())
                                        .width(Length::Fixed(64.0))
                                        .height(Length::Fixed(64.0))
                                        .content_fit(ContentFit::Contain)
                                        .into()
                                } else {
                                    container(icons::icon(icons::STICKER, 26.0, pal.text_subtle))
                                        .width(Length::Fixed(64.0))
                                        .height(Length::Fixed(64.0))
                                        .align_x(Alignment::Center)
                                        .align_y(Alignment::Center)
                                        .into()
                                };
                            r = r.push(
                                button(thumb_el)
                                    .on_press(Message::SendRecentSticker(item.local_path.clone()))
                                    .padding(4)
                                    .style(menu_item_style),
                            );
                        }
                        grid = grid.push(r);
                    }
                    scrollable(grid)
                        .direction(thin_scrollbar_direction())
                        .style(thin_scrollable_style)
                        .height(Length::Fixed(240.0))
                        .width(Length::Fill)
                        .into()
                }
            }
        };

        let card = container(column![header, h_divider(), body].spacing(8).padding(10))
            .width(Length::Fixed(332.0))
            .style(menu_card_style);

        container(card)
            .padding(iced::Padding {
                top: 0.0,
                right: 0.0,
                bottom: 72.0,
                left: 428.0,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Start)
            .align_y(Alignment::End)
            .into()
    }

    fn view_chat_context_dropdown(&self, ctx: &ChatContextMenuState) -> Element<'_, Message> {
        let Some(chat) = self.chats.iter().find(|c| c.jid == ctx.chat_jid) else {
            return Space::new().width(0).height(0).into();
        };
        let pal = self.palette();
        let jid = chat.jid.clone();
        let mut items = column![
            menu_action_item(
                icons::ARCHIVE,
                if chat.is_archived {
                    "Desarquivar conversa"
                } else {
                    "Arquivar conversa"
                },
                pal.text_primary,
                Message::ToggleArchiveChat(jid.clone()),
            ),
            menu_action_item(
                if chat.is_muted {
                    icons::BELL
                } else {
                    icons::BELL_OFF
                },
                if chat.is_muted {
                    "Reativar notificações"
                } else {
                    "Silenciar notificações"
                },
                pal.text_primary,
                Message::ToggleMuteChat(jid.clone()),
            ),
            menu_action_item(
                icons::PIN,
                if chat.is_pinned {
                    "Desafixar conversa"
                } else {
                    "Fixar conversa"
                },
                pal.text_primary,
                Message::TogglePinChat(jid.clone()),
            ),
            menu_action_item(
                icons::UNREAD,
                if chat.unread_count > 0 {
                    "Marcar como lida"
                } else {
                    "Marcar como não lida"
                },
                pal.text_primary,
                Message::ToggleUnreadChat(jid.clone()),
            ),
            menu_action_item(
                if chat.is_favorite {
                    icons::HEART_FILLED
                } else {
                    icons::HEART
                },
                if chat.is_favorite {
                    "Remover dos favoritos"
                } else {
                    "Adicionar aos favoritos"
                },
                if chat.is_favorite {
                    ACCENT_BRIGHT
                } else {
                    pal.text_primary
                },
                Message::ToggleFavoriteChat(jid.clone()),
            ),
            container(h_divider()).padding([4, 6]),
        ]
        .spacing(2)
        .padding(6);

        if !chat.is_group {
            if chat.is_blocked {
                items = items.push(menu_action_item(
                    icons::BLOCK,
                    "Desbloquear",
                    pal.text_primary,
                    Message::UnblockChat(jid.clone()),
                ));
            } else {
                items = items.push(menu_action_item(
                    icons::BLOCK,
                    "Bloquear",
                    pal.text_primary,
                    Message::RequestBlockChat(jid.clone()),
                ));
            }
        }

        items = items
            .push(menu_action_item(
                icons::CLEAR_CHAT,
                "Limpar conversa",
                pal.text_primary,
                Message::RequestClearChat(jid.clone()),
            ))
            .push(menu_action_item(
                icons::TRASH,
                "Apagar conversa",
                DANGER,
                Message::RequestDeleteChat(jid),
            ));

        let menu = container(items)
            .width(Length::Fixed(248.0))
            .style(menu_card_style);

        container(menu)
            .padding(iced::Padding {
                top: 140.0,
                left: 165.0,
                right: 0.0,
                bottom: 0.0,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_photo_album_item<'a>(
        &'a self,
        album_msgs: Vec<&'a ChatMessage>,
        is_group: bool,
        show_sender_header: bool,
        is_first_in_group: bool,
    ) -> Element<'a, Message> {
        let first = album_msgs[0];
        let last = album_msgs[album_msgs.len() - 1];
        let from_me = first.from_me;
        let pal = self.palette();
        let mut inner = column![].spacing(4);

        if show_sender_header {
            inner = inner.push(
                text(&first.sender_name)
                    .size(12)
                    .color(sender_name_color(&first.sender)),
            );
        }

        let cell_size = if self.right_panel.is_some() {
            132.0
        } else {
            156.0
        };
        let mut grid = column![].spacing(4);
        for pair in album_msgs.chunks(2) {
            let mut r = row![].spacing(4);
            for m in pair {
                let handle = m.media.as_ref().and_then(|mi| {
                    mi.local_path
                        .as_deref()
                        .and_then(|lp| self.media_handles.get(lp))
                        .or_else(|| {
                            mi.thumb_path
                                .as_deref()
                                .and_then(|tp| self.media_handles.get(tp))
                        })
                });
                let visual: Element<'a, Message> = if let Some(h) = handle {
                    image(h.clone())
                        .width(Length::Fixed(cell_size))
                        .height(Length::Fixed(cell_size))
                        .content_fit(ContentFit::Cover)
                        .into()
                } else {
                    container(icons::icon(icons::IMAGE, 28.0, pal.text_subtle))
                        .width(Length::Fixed(cell_size))
                        .height(Length::Fixed(cell_size))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(media_placeholder_bg_style)
                        .into()
                };
                let cell: Element<'a, Message> = if let Some(ref mi) = m.media
                    && let Some(ref lp) = mi.local_path
                {
                    mouse_area(visual)
                        .interaction(iced::mouse::Interaction::Pointer)
                        .on_press(Message::OpenMediaLightbox {
                            local_path: lp.clone(),
                            caption: mi.caption.clone(),
                            file_name: file_name_from_path(lp),
                        })
                        .into()
                } else {
                    visual
                };
                r = r.push(container(cell).clip(true));
            }
            grid = grid.push(r);
        }
        inner = inner.push(grid);

        let meta_color = if from_me && !pal.is_light {
            Color::from_rgba(0.945, 0.949, 0.953, 0.65)
        } else {
            pal.text_muted
        };
        let mut meta = row![
            text(format!("{} fotos", album_msgs.len()))
                .size(10.5)
                .color(meta_color),
            Space::new().width(Length::Fill),
            text(format_clock_time(last.timestamp))
                .size(10.5)
                .color(meta_color),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        if from_me {
            meta = meta.push(receipt_tick_icon(last.status, 14.0, meta_color));
        }
        inner = inner.push(meta);

        let bubble = container(inner)
            .padding(5)
            .max_width(cell_size * 2.0 + 18.0)
            .style(move |theme| bubble_style_themed(theme, from_me, is_first_in_group, false));
        let bubble: Element<'a, Message> = if self.selection_mode {
            bubble.into()
        } else {
            mouse_area(bubble)
                .on_right_press(Message::ToggleMessageMenu(first.id.clone()))
                .into()
        };

        let mut main_row = row![].spacing(6).align_y(Alignment::Center).width(Length::Fill);
        if from_me {
            main_row = main_row.push(Space::new().width(Length::Fill)).push(bubble);
        } else {
            if is_group {
                if show_sender_header {
                    main_row = main_row.push(self.view_avatar(
                        &first.sender,
                        &first.sender_name,
                        false,
                        28.0,
                        true,
                    ));
                } else {
                    main_row = main_row.push(Space::new().width(28.0));
                }
            }
            main_row = main_row.push(bubble).push(Space::new().width(Length::Fill));
        }
        main_row.into()
    }

    fn view_poll_card<'a>(
        &'a self,
        msg: &'a ChatMessage,
        poll: &'a PollMessageData,
        meta_inline: row::Row<'a, Message>,
        max_w: f32,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let width_px = max_w.clamp(220.0, 300.0);
        let mut col = column![
            row![
                icons::icon(icons::POLL, 15.0, WA_GREEN),
                text(&poll.question)
                    .size(scaled_font_size(14.0, self.settings.font_scale))
                    .font(Font {
                        weight: font::Weight::Bold,
                        ..Font::DEFAULT
                    })
                    .color(pal.text_primary),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text(if poll.selectable_count == 1 {
                "Escolha uma opção"
            } else {
                "Escolha uma ou mais opções"
            })
            .size(11)
            .color(pal.text_muted),
        ]
        .spacing(6)
        .width(Length::Fixed(width_px));

        let total = poll.total_votes.max(1) as f32;
        for opt in &poll.options {
            let ratio = (opt.votes as f32 / total).clamp(0.0, 1.0);
            let bar_w = (width_px - 20.0) * ratio;
            let voted = opt.voted_by_me;
            let opt_row = button(
                column![
                    row![
                        container(if voted {
                            Element::from(icons::icon(icons::CHECK, 12.0, Color::BLACK))
                        } else {
                            Element::from(Space::new().width(12.0).height(12.0))
                        })
                        .width(Length::Fixed(18.0))
                        .height(Length::Fixed(18.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |theme| checkbox_style(theme, voted)),
                        text(&opt.name)
                            .size(13)
                            .color(pal.text_primary)
                            .width(Length::Fill),
                        text(opt.votes.to_string()).size(11.5).color(pal.text_muted),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    container(
                        container(Space::new().width(bar_w.max(0.0)).height(5.0)).style(|_| {
                            container::Style {
                                background: Some(Background::Color(WA_GREEN)),
                                border: Border {
                                    radius: 3.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }
                        }),
                    )
                    .width(Length::Fill)
                    .height(Length::Fixed(5.0))
                    .style(move |theme| container::Style {
                        background: Some(Background::Color(palette_for(theme).bg_code)),
                        border: Border {
                            radius: 3.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                ]
                .spacing(4),
            )
            .on_press(Message::VotePollOption {
                message_id: msg.id.clone(),
                option_name: opt.name.clone(),
            })
            .padding([5, 6])
            .width(Length::Fill)
            .style(menu_item_style);
            col = col.push(opt_row);
        }

        col = col.push(
            row![
                text(format!("{} votos", poll.total_votes))
                    .size(11)
                    .color(pal.text_muted),
                Space::new().width(Length::Fill),
                meta_inline,
            ]
            .align_y(Alignment::Center),
        );
        col.into()
    }

    fn view_contact_card<'a>(
        &'a self,
        contact: &'a ContactCardData,
        meta_inline: row::Row<'a, Message>,
        max_w: f32,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let initials = avatar_initials(&contact.display_name, false);
        let mut info = column![
            row![
                icons::icon(icons::USER_CARD, 13.0, WA_GREEN),
                text(&contact.display_name)
                    .size(13.5)
                    .font(Font {
                        weight: font::Weight::Semibold,
                        ..Font::DEFAULT
                    })
                    .color(pal.text_primary),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        ]
        .spacing(2)
        .width(Length::Fill);
        if let Some(ref phone) = contact.phone {
            info = info.push(text(phone).size(11.5).color(pal.text_muted));
        }

        let mut col = column![
            row![
                container(text(initials).size(14).color(Color::WHITE))
                    .width(Length::Fixed(40.0))
                    .height(Length::Fixed(40.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| avatar_circle_style(WA_GREEN, 20.0)),
                info,
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        ]
        .spacing(8)
        .width(Length::Fixed(max_w.clamp(210.0, 280.0)));

        let footer = if let Some(ref phone) = contact.phone
            && !phone.trim().is_empty()
        {
            col = col.push(h_divider());
            row![
                button(
                    row![
                        icons::icon(icons::CHAT_BUBBLE, 13.0, WA_GREEN),
                        text("Conversar").size(12).color(WA_GREEN),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::StartChatFromContactCard(phone.clone()))
                .padding([4, 10])
                .style(secondary_pill_button_style),
                Space::new().width(Length::Fill),
                meta_inline,
            ]
            .align_y(Alignment::Center)
        } else {
            row![Space::new().width(Length::Fill), meta_inline].align_y(Alignment::Center)
        };
        col = col.push(footer);
        col.into()
    }

    fn view_location_card<'a>(
        &'a self,
        loc: &'a LocationData,
        meta_inline: row::Row<'a, Message>,
        max_w: f32,
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let title = loc
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Localização compartilhada");
        let coords = format!("{:.5}, {:.5}", loc.latitude, loc.longitude);
        let map_url = format!("https://maps.google.com/?q={},{}", loc.latitude, loc.longitude);

        column![
            container(
                row![
                    icons::icon(icons::MAP_PIN, 26.0, DANGER),
                    column![
                        text(title).size(13).color(pal.text_primary),
                        text(loc.address.clone().unwrap_or(coords))
                            .size(11.5)
                            .color(pal.text_muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(10)
            .width(Length::Fill)
            .style(move |theme| {
                let p = palette_for(theme);
                container::Style {
                    background: Some(Background::Color(p.bg_quote_in)),
                    border: Border {
                        radius: 8.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            }),
            row![
                button(
                    row![
                        icons::icon(icons::LINK, 13.0, WA_GREEN),
                        text("Abrir no Mapa").size(12).color(WA_GREEN),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::OpenUrl(map_url))
                .padding([4, 10])
                .style(secondary_pill_button_style),
                Space::new().width(Length::Fill),
                meta_inline,
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(6)
        .width(Length::Fixed(max_w.clamp(220.0, 290.0)))
        .into()
    }

    fn view_create_poll_modal<'a>(&'a self, modal: &'a CreatePollModalState) -> Element<'a, Message> {
        let pal = self.palette();
        let mut opts_col = column![].spacing(6);
        for (idx, opt) in modal.options.iter().enumerate() {
            let mut r = row![
                text_input(&format!("Opção {}", idx + 1), opt)
                    .on_input(move |v| Message::PollOptionChanged(idx, v))
                    .padding([8, 10])
                    .size(13)
                    .style(pill_input_style)
                    .width(Length::Fill),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            if modal.options.len() > 2 {
                r = r.push(
                    button(icons::icon(icons::CLOSE, 14.0, pal.text_muted))
                        .on_press(Message::RemovePollOption(idx))
                        .padding(4)
                        .style(icon_ghost_button_style),
                );
            }
            opts_col = opts_col.push(r);
        }
        if modal.options.len() < 6 {
            opts_col = opts_col.push(
                button(text("+ Adicionar opção").size(12.5).color(WA_GREEN))
                    .on_press(Message::AddPollOption)
                    .padding([4, 6])
                    .style(ghost_pill_button_style),
            );
        }

        let card = container(
            column![
                row![
                    icons::icon(icons::POLL, 18.0, WA_GREEN),
                    text("Criar enquete").size(17).color(pal.text_primary).width(Length::Fill),
                    button(icons::icon(icons::CLOSE, 18.0, pal.text_muted))
                        .on_press(Message::CloseCreatePollModal)
                        .padding(4)
                        .style(icon_ghost_button_style),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text("Pergunta").size(12).color(pal.text_muted),
                text_input("Faça uma pergunta...", &modal.question)
                    .on_input(Message::PollQuestionChanged)
                    .padding([9, 12])
                    .size(13.5)
                    .style(pill_input_style)
                    .width(Length::Fill),
                text("Opções").size(12).color(pal.text_muted),
                opts_col,
                checkbox(modal.allow_multiple)
                    .label("Permitir várias respostas")
                    .on_toggle(Message::TogglePollAllowMultiple)
                    .size(16)
                    .text_size(12.5),
                row![
                    Space::new().width(Length::Fill),
                    button(text("Cancelar").size(13).color(pal.text_muted))
                        .on_press(Message::CloseCreatePollModal)
                        .padding([8, 16])
                        .style(ghost_pill_button_style),
                    button(text("Enviar enquete").size(13).color(Color::BLACK))
                        .on_press(Message::SubmitCreatePoll)
                        .padding([8, 16])
                        .style(accent_pill_button_style),
                ]
                .spacing(8),
            ]
            .spacing(10)
            .padding(20),
        )
        .width(Length::Fixed(420.0))
        .style(modal_card_style);

        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(BG_BACKDROP)),
                ..Default::default()
            })
            .into()
    }

    fn view_chat_confirm_modal<'a>(&'a self, action: &'a ChatConfirmAction) -> Element<'a, Message> {
        let pal = self.palette();
        let (title, desc, confirm_label) = match action {
            ChatConfirmAction::Block { name, .. } => (
                format!("Bloquear {name}?"),
                "Contatos bloqueados não poderão ligar nem enviar mensagens para você.".to_string(),
                "Bloquear",
            ),
            ChatConfirmAction::Clear { name, .. } => (
                "Limpar todas as mensagens desta conversa?".to_string(),
                format!("Todas as mensagens locais de \"{name}\" serão removidas."),
                "Limpar conversa",
            ),
            ChatConfirmAction::Delete { name, .. } => (
                "Apagar esta conversa e todo o histórico local?".to_string(),
                format!("A conversa \"{name}\" será removida da lista."),
                "Apagar conversa",
            ),
        };
        let card = container(
            column![
                text(title).size(16.5).color(pal.text_primary),
                text(desc).size(13).color(pal.text_muted),
                row![
                    Space::new().width(Length::Fill),
                    button(text("Cancelar").size(13).color(pal.text_muted))
                        .on_press(Message::CancelChatAction)
                        .padding([8, 16])
                        .style(ghost_pill_button_style),
                    button(text(confirm_label).size(13).color(Color::WHITE))
                        .on_press(Message::ConfirmChatAction)
                        .padding([8, 16])
                        .style(danger_pill_button_style),
                ]
                .spacing(8),
            ]
            .spacing(14)
            .padding(22),
        )
        .width(Length::Fixed(390.0))
        .style(modal_card_style);

        let backdrop = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(BG_BACKDROP)),
                    ..Default::default()
                }),
        )
        .on_press(Message::CancelChatAction);

        Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(backdrop)
            .push(
                container(card)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .into()
    }

    fn view_my_profile_panel(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let me = self.status_groups.iter().find(|g| g.is_me);
        let my_name = me
            .map(|g| safe_display_name(&g.sender_name, &g.sender_jid))
            .filter(|n| !n.is_empty() && n != "Contato")
            .unwrap_or_else(|| "Minha conta".to_string());
        let my_phone = me
            .and_then(|g| format_own_identity_phone(&g.sender_jid))
            .unwrap_or_else(|| "Conectado ao WhatsApp".to_string());

        let conn_label = match &self.status {
            ConnectionStatus::Connected => "Online e sincronizado",
            ConnectionStatus::Connecting => "Conectando...",
            ConnectionStatus::AwaitingQr => "Aguardando QR Code",
            ConnectionStatus::Disconnected(_) => "Desconectado",
            ConnectionStatus::LoggedOut => "Sessão encerrada",
        };

        let body = column![
            container(
                column![
                    self.view_own_avatar_circle(112.0),
                    Space::new().height(6.0),
                    text(my_name).size(19).color(pal.text_primary),
                    text(my_phone).size(13).color(pal.text_muted),
                ]
                .spacing(4)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([20, 14])
            .style(info_section_card_style),
            container(
                column![
                    text("Status da conexão").size(11.5).color(ACCENT_BRIGHT),
                    text(conn_label).size(13.5).color(pal.text_primary),
                ]
                .spacing(4)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding(14)
            .style(info_section_card_style),
            button(
                row![
                    icons::icon(icons::STATUS_RING, 16.0, Color::BLACK),
                    text("Atualizar meu Status").size(13).color(Color::BLACK),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press(Message::OpenStatusFromProfile)
            .padding([10, 16])
            .width(Length::Fill)
            .style(accent_pill_button_style),
            button(
                row![
                    icons::icon(icons::SETTINGS, 16.0, pal.text_primary),
                    text("Configurações").size(13).color(pal.text_primary),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press(Message::OpenSettingsPanel)
            .padding([10, 16])
            .width(Length::Fill)
            .style(secondary_pill_button_style),
        ]
        .spacing(12)
        .padding([16, 14])
        .width(Length::Fill);

        column![
            self.view_drawer_header("Meu Perfil", false),
            h_divider(),
            scrollable(body)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_leave_group_confirm_modal<'a>(&'a self, group_jid: &'a str) -> Element<'a, Message> {
        let pal = self.palette();
        let card = container(
            column![
                text("Sair do grupo?").size(17).color(pal.text_primary),
                text("Você deixará de receber mensagens deste grupo.")
                    .size(13)
                    .color(pal.text_muted),
                row![
                    Space::new().width(Length::Fill),
                    button(text("Cancelar").size(13).color(pal.text_muted))
                        .on_press(Message::CancelLeaveGroup)
                        .padding([8, 16])
                        .style(ghost_pill_button_style),
                    button(text("Sair do grupo").size(13).color(Color::WHITE))
                        .on_press(Message::ConfirmLeaveGroup(group_jid.to_string()))
                        .padding([8, 16])
                        .style(danger_pill_button_style),
                ]
                .spacing(8),
            ]
            .spacing(14)
            .padding(22),
        )
        .width(Length::Fixed(360.0))
        .style(modal_card_style);

        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(BG_BACKDROP)),
                ..Default::default()
            })
            .into()
    }

    fn view_starred_messages_panel<'a>(
        &'a self,
        items: &'a [ChatMessage],
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let mut col = column![].spacing(8).padding(14).width(Length::Fill);
        if items.is_empty() {
            col = col.push(
                container(
                    text("Nenhuma mensagem favorita ainda.")
                        .size(13)
                        .color(pal.text_muted),
                )
                .padding(24)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        } else {
            for msg in items {
                let chat_name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == msg.chat_jid)
                    .map(|c| c.name.as_str())
                    .unwrap_or("Conversa");
                let body_preview = if msg.body.trim().is_empty() {
                    msg.media
                        .as_ref()
                        .map(|m| m.kind.label_pt().to_string())
                        .unwrap_or_else(|| "Mensagem".to_string())
                } else {
                    truncate_chars(&collapse_preview_whitespace(&msg.body), 90)
                };
                col = col.push(
                    button(
                        column![
                            row![
                                icons::icon(icons::STAR_FILLED, 12.0, STAR_GOLD),
                                text(chat_name).size(12).color(WA_GREEN).width(Length::Fill),
                                text(format_clock_time(msg.timestamp))
                                    .size(10.5)
                                    .color(pal.text_muted),
                            ]
                            .spacing(5)
                            .align_y(Alignment::Center),
                            text(body_preview).size(12.5).color(pal.text_primary),
                        ]
                        .spacing(4)
                        .width(Length::Fill),
                    )
                    .on_press(Message::OpenMessageFromStarred {
                        chat_jid: msg.chat_jid.clone(),
                        message_id: msg.id.clone(),
                    })
                    .padding([8, 10])
                    .width(Length::Fill)
                    .style(menu_item_style),
                );
            }
        }

        column![
            self.view_drawer_header("Mensagens favoritas", false),
            h_divider(),
            scrollable(col)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_settings_panel(&self) -> Element<'_, Message> {
        column![
            self.view_drawer_header("Configurações", false),
            h_divider(),
            scrollable(self.view_settings_body())
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_settings_body(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let theme_row = row![
            button(
                row![
                    icons::icon(icons::MOON, 14.0, if !self.settings.theme_light { ACCENT_BRIGHT } else { pal.text_muted }),
                    text("Escuro").size(12.5).color(if !self.settings.theme_light { ACCENT_BRIGHT } else { pal.text_primary }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SetThemeLight(false))
            .padding([7, 14])
            .style({
                let active = !self.settings.theme_light;
                move |theme, status| chip_style(theme, active, status)
            }),
            button(
                row![
                    icons::icon(icons::SUN, 14.0, if self.settings.theme_light { ACCENT_BRIGHT } else { pal.text_muted }),
                    text("Claro").size(12.5).color(if self.settings.theme_light { ACCENT_BRIGHT } else { pal.text_primary }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SetThemeLight(true))
            .padding([7, 14])
            .style({
                let active = self.settings.theme_light;
                move |theme, status| chip_style(theme, active, status)
            }),
        ]
        .spacing(8);

        let font_chip = |label: &'static str, scale: f32| {
            let active = (self.settings.font_scale - scale).abs() < 0.03;
            button(text(label).size(12).color(if active {
                ACCENT_BRIGHT
            } else {
                pal.text_primary
            }))
            .on_press(Message::SetFontScale(scale))
            .padding([6, 10])
            .style(move |theme, status| chip_style(theme, active, status))
        };

        let body = column![
            container(
                column![
                    text("Tema").size(12.5).color(WA_GREEN),
                    theme_row,
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            container(
                column![
                    text("Papel de parede do chat").size(12.5).color(WA_GREEN),
                    checkbox(self.settings.wallpaper_enabled)
                        .label("Exibir padrão sutil atrás das mensagens")
                        .on_toggle(Message::ToggleWallpaper)
                        .size(16)
                        .text_size(12.5),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            container(
                column![
                    text("Tamanho da fonte").size(12.5).color(WA_GREEN),
                    row![
                        font_chip("Pequena", 0.9),
                        font_chip("Normal", 1.0),
                        font_chip("Grande", 1.15),
                    ]
                    .spacing(6),
                    text(format!(
                        "Prévia: Olá! ({:.0}%)",
                        self.settings.font_scale * 100.0
                    ))
                    .size(scaled_font_size(14.0, self.settings.font_scale))
                    .color(pal.text_primary),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            container(
                column![
                    text("Notificações e sons").size(12.5).color(WA_GREEN),
                    checkbox(self.settings.notifications_enabled)
                        .label("Mostrar notificações do sistema")
                        .on_toggle(Message::ToggleNotificationsEnabled)
                        .size(16)
                        .text_size(12.5),
                    checkbox(self.settings.sound_enabled)
                        .label("Reproduzir som ao receber mensagem")
                        .on_toggle(Message::ToggleSoundEnabled)
                        .size(16)
                        .text_size(12.5),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            container(
                column![
                    text("Armazenamento").size(12.5).color(WA_GREEN),
                    text(format!(
                        "Cache local: {}",
                        format_bytes_human(self.media_cache_bytes)
                    ))
                    .size(13)
                    .color(pal.text_primary),
                    button(
                        row![
                            icons::icon(icons::TRASH, 14.0, DANGER),
                            text("Limpar cache de mídias").size(12.5).color(DANGER),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::ClearMediaCache)
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(|theme, status| danger_outline_button_style(theme, true, status)),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
        ]
        .spacing(12)
        .padding(14)
        .width(Length::Fill);

        body.into()
    }

    fn view_drag_drop_overlay(&self) -> Element<'_, Message> {
        let card = container(
            column![
                icons::icon(icons::DOCUMENT, 44.0, ACCENT_BRIGHT),
                text("Solte aqui para enviar")
                    .size(20)
                    .color(self.palette().text_primary),
                text("Imagem, vídeo ou documento")
                    .size(13)
                    .color(self.palette().text_muted),
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .padding([44, 64])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.063, 0.208, 0.161, 0.86))),
            border: Border {
                color: WA_GREEN,
                width: 2.0,
                radius: 18.0.into(),
            },
            ..Default::default()
        });

        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.45))),
                ..Default::default()
            })
            .into()
    }
}

fn message_status_for_event(from_me: bool) -> MessageReceiptStatus {
    if from_me {
        MessageReceiptStatus::Sent
    } else {
        MessageReceiptStatus::Delivered
    }
}

fn view_avatar_with_status_ring<'a>(
    avatar_el: Element<'a, Message>,
    size: f32,
    ring: StatusRingState,
    bg_gap: Color,
) -> Element<'a, Message> {
    let (ring_color, ring_width) = match ring {
        StatusRingState::None => return avatar_el,
        StatusRingState::Unviewed => (ACCENT_BRIGHT, 2.5),
        StatusRingState::Viewed => (Color::from_rgb(0.420, 0.455, 0.482), 2.0),
    };
    let gap = 2.0;
    let inner_size = size + gap * 2.0;
    let outer_size = inner_size + ring_width * 2.0;
    let inner = container(avatar_el)
        .width(Length::Fixed(inner_size))
        .height(Length::Fixed(inner_size))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(bg_gap)),
            border: Border {
                radius: (inner_size / 2.0).into(),
                ..Default::default()
            },
            ..Default::default()
        });
    container(inner)
        .width(Length::Fixed(outer_size))
        .height(Length::Fixed(outer_size))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(ring_color)),
            border: Border {
                radius: (outer_size / 2.0).into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

fn receipt_tick_icon<'a>(
    status: MessageReceiptStatus,
    size: f32,
    muted_color: Color,
) -> Element<'a, Message> {
    match status {
        MessageReceiptStatus::Pending => icons::icon(icons::CLOCK, size - 1.5, muted_color).into(),
        MessageReceiptStatus::Sent => icons::icon(icons::CHECK, (size - 1.0).max(12.0), muted_color).into(),
        MessageReceiptStatus::Delivered => {
            icons::icon(icons::DOUBLE_CHECK, size + 1.0, muted_color).into()
        }
        MessageReceiptStatus::Read | MessageReceiptStatus::Played => {
            icons::icon(icons::DOUBLE_CHECK, size + 1.0, RECEIPT_BLUE).into()
        }
    }
}

fn view_info_tab_btn<'a>(label: String, active: bool, target: InfoTab) -> Element<'a, Message> {
    button(
        text(label)
            .size(11.0)
            .wrapping(text::Wrapping::None)
            .style(move |theme| {
                let pal = palette_for(theme);
                text::Style {
                    color: Some(if active { ACCENT_BRIGHT } else { pal.text_muted }),
                }
            }),
    )
    .on_press(Message::SetInfoTab(target))
    .padding([5, 8])
    .style(move |theme, status| chip_style(theme, active, status))
    .into()
}

fn info_section_card_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_rail)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..Default::default()
    }
}

fn shared_item_row_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_sidebar)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn tick_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => {
            Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14)))
        }
        _ => None,
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 6.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn menu_action_item<'a>(
    svg_bytes: &'static [u8],
    label: &'static str,
    color: Color,
    msg: Message,
) -> Element<'a, Message> {
    button(
        row![
            icons::icon(svg_bytes, 16.0, color),
            text(label).size(13).color(color),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .on_press(msg)
    .padding([8, 12])
    .width(Length::Fill)
    .style(menu_item_style)
    .into()
}

fn wa_event_stream() -> impl iced::futures::Stream<Item = WaEvent> {
    iced::stream::channel(64, async |mut output| {
        let rx_opt = EVENT_RX.lock().ok().and_then(|mut g| g.take());
        let Some(mut rx) = rx_opt else {
            return;
        };

        while let Some(event) = rx.recv().await {
            if output.send(event).await.is_err() {
                break;
            }
        }
    })
}

fn format_clock_time(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    match Local.timestamp_opt(ts, 0).single() {
        Some(dt) => dt.format("%H:%M").to_string(),
        None => String::new(),
    }
}

fn is_invisible_preview_char(c: char) -> bool {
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

fn sanitize_group_sender_prefix(raw: Option<&str>) -> Option<String> {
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

fn collapse_preview_whitespace(s: &str) -> String {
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

fn sanitize_quoted_sender(raw: Option<&str>) -> String {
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

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

fn sender_name_color(sender: &str) -> Color {
    const PALETTE: [Color; 8] = [
        Color::from_rgb(0.325, 0.741, 0.922), // azul claro
        Color::from_rgb(0.953, 0.659, 0.255), // laranja suave
        Color::from_rgb(0.910, 0.451, 0.608), // rosa
        Color::from_rgb(0.569, 0.749, 0.365), // verde limão
        Color::from_rgb(0.749, 0.561, 0.953), // lilás
        Color::from_rgb(0.247, 0.788, 0.722), // turquesa
        Color::from_rgb(0.953, 0.502, 0.435), // coral
        Color::from_rgb(0.933, 0.808, 0.322), // amarelo
    ];
    let hash = sender
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

fn avatar_fallback_color(jid: &str) -> Color {
    const PALETTE: [Color; 8] = [
        Color::from_rgb(0.082, 0.396, 0.376),
        Color::from_rgb(0.169, 0.353, 0.510),
        Color::from_rgb(0.369, 0.255, 0.467),
        Color::from_rgb(0.494, 0.267, 0.322),
        Color::from_rgb(0.510, 0.341, 0.169),
        Color::from_rgb(0.220, 0.416, 0.294),
        Color::from_rgb(0.192, 0.392, 0.478),
        Color::from_rgb(0.431, 0.325, 0.239),
    ];
    let hash = jid
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

// --- Estilos ---

fn v_divider<'a>() -> Element<'a, Message> {
    container(Space::new().width(Length::Fixed(1.0)).height(Length::Fill))
        .style(divider_style)
        .into()
}

fn h_divider<'a>() -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(Length::Fixed(1.0)))
        .style(divider_style)
        .into()
}

fn divider_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).border_subtle)),
        ..Default::default()
    }
}

fn thin_scrollbar_direction() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::new()
            .width(5.0)
            .margin(1.0)
            .scroller_width(5.0),
    )
}

fn thin_scrollable_style(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let pal = palette_for(theme);
    let (rgb, alphas) = if pal.is_light {
        ((0.0, 0.0, 0.0), (0.34, 0.24, 0.14, 0.08))
    } else {
        ((1.0, 1.0, 1.0), (0.34, 0.26, 0.14, 0.08))
    };
    let scroller_color = match status {
        scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => Color::from_rgba(rgb.0, rgb.1, rgb.2, alphas.0),
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        } => Color::from_rgba(rgb.0, rgb.1, rgb.2, alphas.1),
        scrollable::Status::Hovered { .. } => Color::from_rgba(rgb.0, rgb.1, rgb.2, alphas.2),
        _ => Color::from_rgba(rgb.0, rgb.1, rgb.2, alphas.3),
    };
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: Background::Color(scroller_color),
            border: Border {
                radius: 3.0.into(),
                ..Default::default()
            },
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: Background::Color(pal.bg_surface),
            border: Border {
                color: pal.border_subtle,
                width: 1.0,
                radius: 12.0.into(),
            },
            shadow: Shadow::default(),
            icon: pal.text_muted,
        },
    }
}

fn chat_canvas_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_chat_canvas)),
        text_color: Some(pal.text_primary),
        ..Default::default()
    }
}

fn rail_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_rail)),
        ..Default::default()
    }
}

fn sidebar_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_sidebar)),
        ..Default::default()
    }
}

fn header_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_header)),
        ..Default::default()
    }
}

fn reply_bar_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_rail)),
        ..Default::default()
    }
}

fn search_pill_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_surface)),
        border: Border {
            radius: 18.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn composer_pill_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_surface)),
        border: Border {
            radius: 24.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn date_pill_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_date_pill)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

fn menu_card_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_menu)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 12.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if pal.is_light { 0.16 } else { 0.5 }),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..Default::default()
    }
}

fn modal_card_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_modal)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 16.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if pal.is_light { 0.22 } else { 0.6 }),
            offset: Vector::new(0.0, 10.0),
            blur_radius: 28.0,
        },
        ..Default::default()
    }
}

fn white_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::WHITE)),
        border: Border {
            radius: 12.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn qr_style(_theme: &Theme) -> qr_code::Style {
    qr_code::Style {
        cell: Color::BLACK,
        background: Color::WHITE,
    }
}

fn bubble_style_themed(
    theme: &Theme,
    from_me: bool,
    is_first_in_group: bool,
    highlighted: bool,
) -> container::Style {
    let pal = palette_for(theme);
    let radius = if is_first_in_group {
        if from_me {
            Radius {
                top_left: 10.0,
                top_right: 2.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            }
        } else {
            Radius {
                top_left: 2.0,
                top_right: 10.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            }
        }
    } else {
        Radius::from(10.0)
    };
    container::Style {
        background: Some(Background::Color(if from_me {
            pal.bg_bubble_out
        } else {
            pal.bg_bubble_in
        })),
        border: if highlighted {
            Border {
                color: WA_GREEN,
                width: 2.0,
                radius,
            }
        } else {
            Border {
                radius,
                ..Default::default()
            }
        },
        ..Default::default()
    }
}

fn borderless_editor_style(theme: &Theme, _status: text_editor::Status) -> text_editor::Style {
    let pal = palette_for(theme);
    text_editor::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        placeholder: pal.text_muted,
        value: pal.text_primary,
        selection: Color::from_rgba(0.0, 0.659, 0.518, 0.35),
    }
}

fn bubble_style(theme: &Theme, from_me: bool, is_first_in_group: bool) -> container::Style {
    let pal = palette_for(theme);
    let radius = if is_first_in_group {
        if from_me {
            Radius {
                top_left: 10.0,
                top_right: 2.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            }
        } else {
            Radius {
                top_left: 2.0,
                top_right: 10.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            }
        }
    } else {
        Radius::from(10.0)
    };
    container::Style {
        background: Some(Background::Color(if from_me {
            pal.bg_bubble_out
        } else {
            pal.bg_bubble_in
        })),
        border: Border {
            radius,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn rail_badge_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(ACCENT_BRIGHT)),
        border: Border {
            color: pal.bg_rail,
            width: 1.5,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

fn unread_badge_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(ACCENT)),
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn avatar_circle_style(bg: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: radius.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn checkbox_style(theme: &Theme, selected: bool) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: if selected {
            Some(Background::Color(ACCENT))
        } else {
            None
        },
        border: Border {
            color: if selected { ACCENT } else { pal.text_muted },
            width: 1.5,
            radius: 11.0.into(),
        },
        ..Default::default()
    }
}

fn rail_button_style(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if active {
        Some(Background::Color(pal.bg_chat_active))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(pal.bg_chat_hover))
    } else {
        None
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn icon_ghost_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(pal.bg_chat_active)),
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: pal.text_muted,
        border: Border {
            radius: 17.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn message_more_button_style(theme: &Theme, open: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if open || matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(pal.bg_chat_active))
    } else {
        None
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 13.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn accent_circle_button_style(radius: f32, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => ACCENT_BRIGHT,
        _ => ACCENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: radius.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn chip_style(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if active {
        pal.bg_chip_active
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        pal.bg_chat_active
    } else {
        pal.bg_surface
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: 16.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn chat_item_style(theme: &Theme, is_selected: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if is_selected {
        pal.bg_chat_active
    } else {
        match status {
            button::Status::Hovered | button::Status::Pressed => pal.bg_chat_hover,
            _ => pal.bg_sidebar,
        }
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: pal.text_primary,
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn menu_item_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(pal.bg_chat_active)),
        _ => None,
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn accent_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => ACCENT_BRIGHT,
        _ => ACCENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::BLACK,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn danger_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Color::from_rgb(0.98, 0.44, 0.50),
        _ => DANGER,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::BLACK,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn secondary_pill_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => pal.bg_chat_active,
        _ => pal.bg_surface,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: pal.text_primary,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn ghost_pill_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(pal.bg_chat_active)),
        _ => None,
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn disabled_pill_button_style(theme: &Theme, _status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    button::Style {
        background: Some(Background::Color(pal.bg_surface)),
        text_color: pal.text_subtle,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn danger_outline_button_style(theme: &Theme, enabled: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if enabled && matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(Color::from_rgba(0.945, 0.361, 0.427, 0.14)))
    } else {
        Some(Background::Color(pal.bg_surface))
    };
    button::Style {
        background: bg,
        border: Border {
            color: if enabled { DANGER } else { pal.border_subtle },
            width: 1.0,
            radius: 20.0.into(),
        },
        ..Default::default()
    }
}

fn borderless_input_style(theme: &Theme, _status: text_input::Status) -> text_input::Style {
    let pal = palette_for(theme);
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        icon: pal.text_muted,
        placeholder: pal.text_muted,
        value: pal.text_primary,
        selection: ACCENT,
    }
}

fn pill_input_style(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let pal = palette_for(theme);
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT,
        _ => pal.border_subtle,
    };
    text_input::Style {
        background: Background::Color(pal.bg_surface),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 18.0.into(),
        },
        icon: pal.text_muted,
        placeholder: pal.text_muted,
        value: pal.text_primary,
        selection: ACCENT,
    }
}

fn proportional_media_size(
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

fn file_name_from_path(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "midia".to_string())
}

fn classify_picked_media_kind(path: &str, sticker: bool) -> (SendPreviewKind, bool) {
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

fn is_previewable_image_path(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp")
}

fn classify_dropped_file_kind(path: &str) -> (SendPreviewKind, bool) {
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

fn can_edit_message(msg: &ChatMessage, now_ts: i64) -> bool {
    msg.from_me
        && !msg.is_deleted
        && msg.media.is_none()
        && now_ts.saturating_sub(msg.timestamp) <= EDIT_WINDOW_SECS
}

fn next_audio_speed(current: f32) -> f32 {
    if current < 1.25 {
        1.5
    } else if current < 1.75 {
        2.0
    } else {
        1.0
    }
}

fn format_audio_speed_label(speed: f32) -> &'static str {
    if speed >= 1.75 {
        "2x"
    } else if speed >= 1.25 {
        "1.5x"
    } else {
        "1x"
    }
}

fn waveform_bars_for_audio(waveform: Option<&[u8]>, seed: &str, count: usize) -> Vec<u8> {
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
struct DocBadgeInfo {
    label: String,
    color: Color,
}

fn document_badge_info(file_name: &str) -> DocBadgeInfo {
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

fn open_document_with_os(path: &str) -> Result<(), String> {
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

fn read_clipboard_image_to_temp_png() -> Option<String> {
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

fn doc_badge_style(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn wa_green_circle_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Color::from_rgb(0.0, 0.74, 0.58),
        _ => WA_GREEN,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: 19.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn audio_speed_active_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Color::from_rgb(0.0, 0.74, 0.58),
        _ => WA_GREEN,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: 12.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn quick_reaction_button_style(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if active {
        Some(Background::Color(pal.bg_chip_active))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(pal.bg_chat_active))
    } else {
        None
    };
    button::Style {
        background: bg,
        border: Border {
            color: if active { WA_GREEN } else { Color::TRANSPARENT },
            width: if active { 1.0 } else { 0.0 },
            radius: 14.0.into(),
        },
        ..Default::default()
    }
}

fn reaction_pill_button_style(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if active {
        pal.bg_chip_active
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        pal.bg_chat_active
    } else {
        pal.bg_surface
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: if active { WA_GREEN } else { pal.border_subtle },
            width: 1.0,
            radius: 12.0.into(),
        },
        ..Default::default()
    }
}

fn media_card_frame_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_surface)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn media_placeholder_bg_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_sidebar)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn transparent_sticker_placeholder_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.04))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
            width: 1.0,
            radius: 14.0.into(),
        },
        ..Default::default()
    }
}

fn media_grid_cell_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_surface)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn media_badge_pill_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.74))),
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn video_slider_style(_theme: &Theme, status: slider::Status) -> slider::Style {
    let active_color = match status {
        slider::Status::Hovered | slider::Status::Dragged => Color::from_rgb(0.0, 0.75, 0.59),
        slider::Status::Active => WA_GREEN,
    };
    let handle_radius = match status {
        slider::Status::Dragged => 7.0,
        slider::Status::Hovered => 6.5,
        slider::Status::Active => 5.5,
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (
                Background::Color(active_color),
                Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.22)),
            ),
            width: 4.0,
            border: Border {
                radius: 2.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle {
                radius: handle_radius,
            },
            background: Background::Color(active_color),
            border_width: 1.5,
            border_color: Color::WHITE,
        },
    }
}

fn media_circle_overlay_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.58))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.25),
            width: 1.5,
            radius: 32.0.into(),
        },
        ..Default::default()
    }
}

fn media_play_circle_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = match status {
        button::Status::Hovered | button::Status::Pressed => 0.78,
        _ => 0.58,
    };
    button::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, alpha))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.3),
            width: 1.5,
            radius: 32.0.into(),
        },
        ..Default::default()
    }
}

fn media_pill_overlay_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = match status {
        button::Status::Hovered | button::Status::Pressed => 0.85,
        _ => 0.68,
    };
    button::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, alpha))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.25),
            width: 1.0,
            radius: 16.0.into(),
        },
        ..Default::default()
    }
}

fn history_pill_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => pal.bg_chat_active,
        _ => pal.bg_date_pill,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 14.0.into(),
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proportional_media_size_scales_and_clamps() {
        assert_eq!(proportional_media_size(None, None, 280.0, 320.0), (240.0, 180.0));
        assert_eq!(
            proportional_media_size(Some(200), Some(150), 280.0, 320.0),
            (200.0, 150.0)
        );
        let (w, h) = proportional_media_size(Some(1600), Some(800), 280.0, 320.0);
        assert!((w - 280.0).abs() < 0.01);
        assert!((h - 140.0).abs() < 0.01);
        let (tw, th) = proportional_media_size(Some(400), Some(1600), 280.0, 320.0);
        assert!(tw >= 140.0 && tw <= 280.0);
        assert!((th - 320.0).abs() < 0.01);
    }

    #[test]
    fn classifies_picked_media_correctly() {
        assert_eq!(
            classify_picked_media_kind("C:\\fotos\\praia.jpg", false),
            (SendPreviewKind::Image, false)
        );
        assert_eq!(
            classify_picked_media_kind("C:\\vids\\clip.MP4", false),
            (SendPreviewKind::Video, false)
        );
        assert_eq!(
            classify_picked_media_kind("C:\\vids\\loop.gif", false),
            (SendPreviewKind::Video, true)
        );
        assert_eq!(
            classify_picked_media_kind("C:\\fig\\gato.webp", true),
            (SendPreviewKind::Sticker, false)
        );
        assert!(is_previewable_image_path("foto.PNG"));
        assert!(!is_previewable_image_path("video.mp4"));
        assert!(!is_previewable_image_path("anim.gif"));
    }

    #[test]
    fn extracts_file_name_from_path() {
        assert_eq!(file_name_from_path("media_cache/images/abc.jpg"), "abc.jpg");
        assert_eq!(file_name_from_path(""), "midia");
    }

    #[test]
    fn decode_media_to_rgba_handles_jpeg_webp_and_mismatched_extension() {
        let dir = std::env::temp_dir().join(format!(
            "wa_rustlevin_decode_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let img = ::image::RgbaImage::from_pixel(160, 80, ::image::Rgba([20, 180, 120, 255]));
        let dyn_img = ::image::DynamicImage::ImageRgba8(img);

        let jpg_path = dir.join("sample.jpg");
        dyn_img
            .to_rgb8()
            .save_with_format(&jpg_path, ::image::ImageFormat::Jpeg)
            .unwrap();
        let (w, h, rgba) = decode_media_to_rgba(jpg_path.to_str().unwrap(), 480).unwrap();
        assert_eq!((w, h), (160, 80));
        assert_eq!(rgba.len(), (160 * 80 * 4) as usize);

        let (dw, dh, drgba) = decode_media_to_rgba(jpg_path.to_str().unwrap(), 80).unwrap();
        assert_eq!((dw, dh), (80, 40));
        assert_eq!(drgba.len(), (80 * 40 * 4) as usize);

        let mut webp_bytes = std::io::Cursor::new(Vec::new());
        dyn_img
            .write_to(&mut webp_bytes, ::image::ImageFormat::WebP)
            .unwrap();
        let webp_raw = webp_bytes.into_inner();

        let webp_path = dir.join("sample.webp");
        std::fs::write(&webp_path, &webp_raw).unwrap();
        let (ww, wh, wrgba) = decode_media_to_rgba(webp_path.to_str().unwrap(), 320).unwrap();
        assert_eq!((ww, wh), (160, 80));
        assert_eq!(wrgba.len(), (160 * 80 * 4) as usize);

        let mismatched_path = dir.join("actually_webp.jpg");
        std::fs::write(&mismatched_path, &webp_raw).unwrap();
        let (mw, mh, mrgba) =
            decode_media_to_rgba(mismatched_path.to_str().unwrap(), 320).unwrap();
        assert_eq!((mw, mh), (160, 80));
        assert_eq!(mrgba.len(), (160 * 80 * 4) as usize);

        let bad_path = dir.join("bad.jpg");
        std::fs::write(&bad_path, b"not an image").unwrap();
        assert!(decode_media_to_rgba(bad_path.to_str().unwrap(), 320).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waveform_bars_resamples_and_falls_back_deterministically() {
        let fallback_a = waveform_bars_for_audio(None, "msg-123", 30);
        let fallback_b = waveform_bars_for_audio(None, "msg-123", 30);
        let fallback_c = waveform_bars_for_audio(None, "msg-456", 30);
        assert_eq!(fallback_a.len(), 30);
        assert_eq!(fallback_a, fallback_b);
        assert_ne!(fallback_a, fallback_c);
        assert!(fallback_a.iter().all(|&v| (12..=100).contains(&v)));

        let raw = vec![0u8, 25, 50, 75, 100];
        let resampled = waveform_bars_for_audio(Some(&raw), "msg-123", 5);
        assert_eq!(resampled, vec![12, 25, 50, 75, 100]);
        assert!(waveform_bars_for_audio(None, "msg-123", 0).is_empty());
    }

    #[test]
    fn document_badge_info_maps_extensions_and_fallback() {
        let pdf = document_badge_info("contrato.pdf");
        assert_eq!(pdf.label, "PDF");
        assert_eq!(pdf.color, Color::from_rgb(0.898, 0.282, 0.282));

        let zip = document_badge_info("backup.ZIP");
        assert_eq!(zip.label, "ZIP");
        assert_eq!(zip.color, Color::from_rgb(0.925, 0.659, 0.176));

        let docx = document_badge_info("relatorio.docx");
        assert_eq!(docx.label, "DOCX");
        assert_eq!(docx.color, Color::from_rgb(0.235, 0.565, 0.910));

        let csv = document_badge_info("dados.csv");
        assert_eq!(csv.label, "CSV");
        assert_eq!(csv.color, WA_GREEN);

        let txt = document_badge_info("notas.txt");
        assert_eq!(txt.label, "TXT");
        assert_eq!(txt.color, Color::from_rgb(0.420, 0.490, 0.565));

        let no_ext = document_badge_info("Makefile");
        assert_eq!(no_ext.label, "ARQ");
        assert_eq!(no_ext.color, Color::from_rgb(0.455, 0.482, 0.506));
    }

    #[test]
    fn edit_eligibility_respects_15_minute_window_and_type() {
        let now = 2_000_000i64;
        let base_msg = ChatMessage {
            id: "1".into(),
            chat_jid: "5511999998888@s.whatsapp.net".into(),
            sender: "me".into(),
            sender_name: "Você".into(),
            body: "olá".into(),
            timestamp: now - 300,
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
            poll: None,
            contact_card: None,
            location: None,
        };
        assert!(can_edit_message(&base_msg, now));

        let boundary = ChatMessage {
            timestamp: now - 900,
            ..base_msg.clone()
        };
        assert!(can_edit_message(&boundary, now));

        let expired = ChatMessage {
            timestamp: now - 901,
            ..base_msg.clone()
        };
        assert!(!can_edit_message(&expired, now));

        let not_mine = ChatMessage {
            from_me: false,
            ..base_msg.clone()
        };
        assert!(!can_edit_message(&not_mine, now));

        let deleted = ChatMessage {
            is_deleted: true,
            ..base_msg.clone()
        };
        assert!(!can_edit_message(&deleted, now));

        let with_media = ChatMessage {
            media: Some(MessageMediaInfo {
                kind: ChatMediaKind::Image,
                mimetype: "image/jpeg".into(),
                width: None,
                height: None,
                duration_secs: None,
                file_length: None,
                is_animated: false,
                is_gif: false,
                thumb_path: None,
                local_path: None,
                download_state: MediaDownloadState::Ready,
                caption: None,
                file_name: None,
                waveform: None,
            }),
            ..base_msg
        };
        assert!(!can_edit_message(&with_media, now));
    }

    #[test]
    fn classifies_dropped_files_and_audio_speed_cycle() {
        assert_eq!(
            classify_dropped_file_kind("C:\\docs\\foto.png"),
            (SendPreviewKind::Image, false)
        );
        assert_eq!(
            classify_dropped_file_kind("C:\\docs\\clip.mov"),
            (SendPreviewKind::Video, false)
        );
        assert_eq!(
            classify_dropped_file_kind("C:\\docs\\anim.gif"),
            (SendPreviewKind::Video, true)
        );
        assert_eq!(
            classify_dropped_file_kind("C:\\docs\\relatorio.pdf"),
            (SendPreviewKind::Document, false)
        );
        assert_eq!(next_audio_speed(1.0), 1.5);
        assert_eq!(next_audio_speed(1.5), 2.0);
        assert_eq!(next_audio_speed(2.0), 1.0);
        assert_eq!(format_audio_speed_label(1.0), "1x");
        assert_eq!(format_audio_speed_label(1.5), "1.5x");
        assert_eq!(format_audio_speed_label(2.0), "2x");
    }

    #[test]
    fn sanitizes_quoted_sender_and_collapses_preview_whitespace() {
        assert_eq!(sanitize_quoted_sender(None), "Mensagem");
        assert_eq!(sanitize_quoted_sender(Some("   ")), "Mensagem");
        assert_eq!(
            sanitize_quoted_sender(Some("122857690505217@lid")),
            "Contato"
        );
        assert_eq!(
            sanitize_quoted_sender(Some("5511999998888@s.whatsapp.net")),
            "+55 11 99999-8888"
        );
        assert_eq!(sanitize_quoted_sender(Some("Kairo")), "Kairo");

        assert_eq!(
            collapse_preview_whitespace("  - bala\r\n-\n-\t fim  "),
            "- bala - - fim"
        );
        assert_eq!(collapse_preview_whitespace("\n\n  \t "), "");
    }

    #[test]
    fn collect_media_decode_targets_skips_audio_and_document_local_paths() {
        let base_media = MessageMediaInfo {
            kind: ChatMediaKind::Audio,
            mimetype: "audio/ogg".into(),
            width: None,
            height: None,
            duration_secs: Some(5),
            file_length: None,
            is_animated: false,
            is_gif: false,
            thumb_path: None,
            local_path: Some("media_cache/audio/a.ogg".into()),
            download_state: MediaDownloadState::Ready,
            caption: None,
            file_name: None,
            waveform: None,
        };
        let mut out = Vec::new();
        collect_media_decode_targets(&base_media, &mut out);
        assert!(out.is_empty());

        let doc_with_thumb = MessageMediaInfo {
            kind: ChatMediaKind::Document,
            mimetype: "application/pdf".into(),
            thumb_path: Some("media_cache/thumbs/d.jpg".into()),
            local_path: Some("media_cache/docs/d.pdf".into()),
            ..base_media.clone()
        };
        collect_media_decode_targets(&doc_with_thumb, &mut out);
        assert_eq!(out, vec![("media_cache/thumbs/d.jpg".to_string(), MAX_THUMB_DECODE_SIDE)]);

        out.clear();
        let img = MessageMediaInfo {
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            thumb_path: None,
            local_path: Some("media_cache/images/i.jpg".into()),
            ..base_media
        };
        collect_media_decode_targets(&img, &mut out);
        assert_eq!(out, vec![("media_cache/images/i.jpg".to_string(), MAX_INLINE_IMAGE_DECODE_SIDE)]);
    }

    #[test]
    fn extract_mention_query_handles_boundaries_and_whitespace() {
        assert_eq!(extract_mention_query("@jo"), Some((0, "jo".to_string())));
        assert_eq!(extract_mention_query("oi @Ana"), Some((3, "Ana".to_string())));
        assert_eq!(extract_mention_query("fala @"), Some((5, String::new())));
        assert_eq!(extract_mention_query("oi @Ana tudo"), None);
        assert_eq!(extract_mention_query("email@dominio.com"), None);
        assert_eq!(extract_mention_query("sem arroba"), None);

        let filtered = filter_mention_candidates(
            &[
                ("123@lid".to_string(), "Leak".to_string()),
                ("5511999@s.whatsapp.net".to_string(), "Ana Silva".to_string()),
                ("5511888@s.whatsapp.net".to_string(), "Bruno".to_string()),
            ],
            "an",
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].1, "Ana Silva");
    }

    #[test]
    fn group_messages_groups_three_plain_images_within_60s() {
        let make_img = |id: &str, ts: i64, caption: Option<&str>| ChatMessage {
            id: id.to_string(),
            chat_jid: "g@g.us".to_string(),
            sender: "a@s.whatsapp.net".to_string(),
            sender_name: "Ana".to_string(),
            body: String::new(),
            timestamp: ts,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: Some(MessageMediaInfo {
                kind: ChatMediaKind::Image,
                mimetype: "image/jpeg".to_string(),
                width: Some(100),
                height: Some(100),
                duration_secs: None,
                file_length: Some(1000),
                is_animated: false,
                is_gif: false,
                thumb_path: None,
                local_path: None,
                download_state: MediaDownloadState::NotDownloaded,
                caption: caption.map(ToOwned::to_owned),
                file_name: None,
                waveform: None,
            }),
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        };

        let m1 = make_img("1", 100, None);
        let m2 = make_img("2", 120, None);
        let m3 = make_img("3", 150, None);
        let m4 = make_img("4", 160, Some("com legenda"));
        let m5 = make_img("5", 300, None);
        let refs = vec![&m1, &m2, &m3, &m4, &m5];
        let grouped = group_messages_for_display(&refs);
        assert_eq!(grouped.len(), 3);
        assert!(matches!(&grouped[0], MessageDisplayItem::Album(v) if v.len() == 3));
        assert!(matches!(&grouped[1], MessageDisplayItem::Single(m) if m.id == "4"));
        assert!(matches!(&grouped[2], MessageDisplayItem::Single(m) if m.id == "5"));
    }

    #[test]
    fn quote_jump_offset_maps_newest_to_zero_and_oldest_to_one() {
        let make = |id: &str| ChatMessage {
            id: id.to_string(),
            chat_jid: "c@s.whatsapp.net".to_string(),
            sender: "a@s.whatsapp.net".to_string(),
            sender_name: "Ana".to_string(),
            body: id.to_string(),
            timestamp: 1,
            from_me: false,
            status: MessageReceiptStatus::Read,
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
            poll: None,
            contact_card: None,
            location: None,
        };
        let msgs = vec![make("a"), make("b"), make("c")];
        assert_eq!(compute_quote_jump_offset(&msgs, "c"), Some(0.0));
        assert_eq!(compute_quote_jump_offset(&msgs, "b"), Some(0.5));
        assert_eq!(compute_quote_jump_offset(&msgs, "a"), Some(1.0));
        assert_eq!(compute_quote_jump_offset(&msgs, "missing"), None);
    }

    #[test]
    fn filter_mention_candidates_allows_resolved_lid_jids_and_blocks_lid_names() {
        let participants = vec![
            ("12345@lid".to_string(), "Kairo".to_string()),
            ("67890@lid".to_string(), "67890@lid".to_string()),
            ("5511999990001@s.whatsapp.net".to_string(), "Carlos".to_string()),
            ("11111@lid".to_string(), "   ".to_string()),
        ];

        let all = filter_mention_candidates(&participants, "");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], ("12345@lid".to_string(), "Kairo".to_string()));
        assert_eq!(
            all[1],
            ("5511999990001@s.whatsapp.net".to_string(), "Carlos".to_string())
        );

        let k = filter_mention_candidates(&participants, "k");
        assert_eq!(k, vec![("12345@lid".to_string(), "Kairo".to_string())]);
    }

    #[test]
    fn scaled_font_size_clamps_and_scales_settings() {
        let settings = AppSettings::default();
        assert_eq!(scaled_font_size(14.0, settings.font_scale), 14.0);
        assert_eq!(scaled_font_size(14.0, 0.9), 13.0);
        assert_eq!(scaled_font_size(14.0, 1.15), 16.0);
        assert_eq!(scaled_font_size(14.0, 9.0), 18.0);
        assert_eq!(scaled_font_size(14.0, 0.1), 11.0);
    }

    #[test]
    fn preview_badge_label_maps_all_media_badges_in_portuguese() {
        assert_eq!(preview_badge_label(PreviewMediaBadge::Photo), "Foto");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Video), "Vídeo");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Sticker), "Figurinha");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Audio), "Áudio");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Document), "Documento");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Poll), "Enquete");
        assert_eq!(
            preview_badge_label(PreviewMediaBadge::Location),
            "Localização"
        );
        assert_eq!(preview_badge_label(PreviewMediaBadge::Contact), "Contato");
    }

    #[test]
    fn rail_section_and_chat_filter_transitions_stay_consistent() {
        assert_eq!(section_for_chat_filter(ChatFilter::All), RailSection::Chats);
        assert_eq!(
            section_for_chat_filter(ChatFilter::Unread),
            RailSection::Chats
        );
        assert_eq!(
            section_for_chat_filter(ChatFilter::Groups),
            RailSection::Chats
        );
        assert_eq!(
            section_for_chat_filter(ChatFilter::Archived),
            RailSection::Archived
        );

        assert_eq!(
            filter_for_rail_section(RailSection::Archived, ChatFilter::All),
            ChatFilter::Archived
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Chats, ChatFilter::Archived),
            ChatFilter::All
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Chats, ChatFilter::Groups),
            ChatFilter::Groups
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Calls, ChatFilter::Unread),
            ChatFilter::Unread
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Status, ChatFilter::Favorites),
            ChatFilter::Favorites
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Channels, ChatFilter::All),
            ChatFilter::All
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Communities, ChatFilter::All),
            ChatFilter::All
        );
    }

    #[test]
    fn sanitize_group_sender_prefix_strips_invisible_and_blocks_lid() {
        assert_eq!(sanitize_group_sender_prefix(None), None);
        assert_eq!(sanitize_group_sender_prefix(Some("   ")), None);
        assert_eq!(
            sanitize_group_sender_prefix(Some("\u{200B}\u{200E}\u{FEFF}\u{3164}\u{2800}")),
            None
        );
        assert_eq!(
            sanitize_group_sender_prefix(Some("123456@lid")),
            None
        );
        assert_eq!(
            sanitize_group_sender_prefix(Some("\u{200E}João  Silva\u{200F}")),
            Some("João Silva".to_string())
        );
        assert_eq!(sanitize_group_sender_prefix(Some("🔥")), Some("🔥".to_string()));
    }

    #[test]
    fn format_subscriber_count_uses_pt_br_and_hides_zero() {
        assert_eq!(format_subscriber_count(0), "Canal");
        assert_eq!(format_subscriber_count(1), "1 seguidor");
        assert_eq!(format_subscriber_count(845), "845 seguidores");
        assert_eq!(format_subscriber_count(12_400), "12,4 mil seguidores");
        assert_eq!(format_subscriber_count(10_000), "10 mil seguidores");
        assert_eq!(format_subscriber_count(1_200_000), "1,2 mi seguidores");
        assert_eq!(format_subscriber_count(2_000_000), "2 mi seguidores");
    }

    #[test]
    fn select_active_animated_sticker_paths_caps_window_and_count() {
        let make_sticker = |idx: usize, animated: bool, deleted: bool| ChatMessage {
            id: format!("m{idx}"),
            chat_jid: "chat@s.whatsapp.net".to_string(),
            sender: "chat@s.whatsapp.net".to_string(),
            sender_name: "Ana".to_string(),
            body: String::new(),
            timestamp: idx as i64,
            from_me: false,
            status: MessageReceiptStatus::Sent,
            is_forwarded: false,
            is_deleted: deleted,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: Some(MessageMediaInfo {
                kind: ChatMediaKind::Sticker,
                mimetype: "image/webp".to_string(),
                width: Some(512),
                height: Some(512),
                duration_secs: None,
                file_length: None,
                is_animated: animated,
                is_gif: false,
                thumb_path: None,
                local_path: Some(format!("stk_{idx}.webp")),
                download_state: MediaDownloadState::Ready,
                caption: None,
                file_name: None,
                waveform: None,
            }),
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        };

        // Old animated stickers outside last 14 messages must be ignored.
        let mut msgs = vec![make_sticker(0, true, false)];
        for i in 1..=14 {
            msgs.push(make_sticker(i, false, false));
        }
        assert!(select_active_animated_sticker_paths(&msgs).is_empty());

        // Inside the last 14 messages, cap to at most 4 newest animated non-deleted stickers.
        let mut many = Vec::new();
        for i in 0..8 {
            many.push(make_sticker(i, true, false));
        }
        many.push(make_sticker(99, true, true)); // deleted must be skipped
        let selected = select_active_animated_sticker_paths(&many);
        assert_eq!(selected.len(), MAX_ACTIVE_ANIMATED_STICKERS);
        for expected in ["stk_7.webp", "stk_6.webp", "stk_5.webp", "stk_4.webp"] {
            assert!(selected.contains(expected), "missing {expected}");
        }
        assert!(!selected.contains("stk_99.webp"));
        assert!(!selected.contains("stk_3.webp"));
    }

    #[test]
    fn in_chat_search_matches_filters_case_insensitively_and_skips_deleted() {
        let mk = |id: &str, body: &str, sender: &str, deleted: bool| ChatMessage {
            id: id.to_string(),
            chat_jid: "c@s.whatsapp.net".to_string(),
            sender: "s@s.whatsapp.net".to_string(),
            sender_name: sender.to_string(),
            body: body.to_string(),
            timestamp: 100,
            from_me: false,
            status: MessageReceiptStatus::Sent,
            is_forwarded: false,
            is_deleted: deleted,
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
        let msgs = vec![
            mk("1", "Promoção de perfume hoje", "Loja", false),
            mk("2", "Nada aqui", "João", false),
            mk("3", "PERFUMES importados", "Loja", false),
            mk("4", "perfume apagado", "Loja", true),
        ];
        assert_eq!(in_chat_search_matches(&msgs, ""), Vec::<String>::new());
        assert_eq!(in_chat_search_matches(&msgs, "perfume"), vec!["1", "3"]);
        assert_eq!(in_chat_search_matches(&msgs, "joão"), vec!["2"]);
    }

    #[test]
    fn next_lightbox_zoom_cycles_1_to_1_5_to_2_to_1() {
        assert!((next_lightbox_zoom(1.0) - 1.5).abs() < 1e-4);
        assert!((next_lightbox_zoom(1.5) - 2.0).abs() < 1e-4);
        assert!((next_lightbox_zoom(2.0) - 1.0).abs() < 1e-4);
        assert!((zoom_out_lightbox(2.0) - 1.5).abs() < 1e-4);
        assert!((zoom_out_lightbox(1.5) - 1.0).abs() < 1e-4);
        assert!((zoom_out_lightbox(1.0) - 1.0).abs() < 1e-4);
    }
}
