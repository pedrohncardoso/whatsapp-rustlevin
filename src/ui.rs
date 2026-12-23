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
    Space, Stack, button, checkbox, column, container, image, mouse_area, qr_code, row, scrollable,
    slider, text, text_input,
};
use iced::window;
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Shadow, Subscription, Task,
    Theme, Vector,
};
use tokio::sync::mpsc;

use crate::audio::{AudioPlayer, VoiceRecorder};
use crate::icons;
use crate::media::{self, AnimatedFrame};
use crate::models::{
    Chat, ChatActivityKind, ChatMediaKind, ChatMessage, ChatPresenceStatus, ConnectionStatus,
    ContactProfileData, GroupInfoData, MediaDownloadState, MessageMediaInfo, MessageReceiptEntry,
    MessageReceiptStatus, ReplyTarget, SharedItemsBundle, WaCommand, WaEvent, avatar_initials,
    chat_subtitle, display_name_from_jid, format_chat_list_time, format_date_separator,
    format_file_size, format_last_seen_pt, format_media_duration, format_receipt_timestamp,
    is_raw_identifier, strip_device_suffix,
};
use crate::notify;
use crate::storage::AppStorage;
use crate::video_player::VideoPlayer;
use crate::wa;

const MESSAGES_DB_PATH: &str = "zap_messages.db";
const MESSAGE_LOAD_LIMIT: usize = 200;
const MAX_MEDIA_HANDLES: usize = 120;
const MAX_MEDIA_DECODE_BATCH: usize = 60;
const MEDIA_DECODE_CHUNK_SIZE: usize = 4;
const MAX_INLINE_IMAGE_DECODE_SIDE: u32 = 640;
const MAX_THUMB_DECODE_SIDE: u32 = 480;
const MAX_STICKER_DECODE_SIDE: u32 = 320;
const MAX_AUTO_DOWNLOAD_PER_SYNC: usize = 15;
const MAX_AUTO_DOWNLOAD_AUDIO_PER_SYNC: usize = 10;
const MAX_ANIMATED_STICKER_FRAMES: usize = 60;
const STICKER_TICK_MS: u64 = 66;
const VIDEO_TICK_MS: u64 = 33;
const AUDIO_TICK_MS: u64 = 100;
const PRESENCE_TICK_MS: u64 = 1000;
const TYPING_EXPIRY_SECS: u64 = 10;
const COMPOSING_THROTTLE_SECS: u64 = 4;
const EDIT_WINDOW_SECS: i64 = 900;
const AUDIO_WAVEFORM_BARS: usize = 30;
const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];
const MEDIA_MAX_WIDTH: f32 = 280.0;
const MEDIA_MAX_HEIGHT: f32 = 320.0;
const STICKER_SIZE: f32 = 156.0;
const MEDIA_GRID_CELL: f32 = 92.0;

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

fn chat_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new(CHAT_SCROLL_ID)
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
}

#[derive(Debug, Clone)]
struct ForwardModalState {
    source_chat_jid: String,
    message_ids: Vec<String>,
    search: String,
    selected_targets: HashSet<String>,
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
    DraftChanged(String),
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
    Noop,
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
    search: String,
    show_new_chat: bool,
    new_chat_phone: String,
    sidebar_menu_open: bool,
    chat_header_menu_open: bool,
    attach_menu_open: bool,
    show_chat_search: bool,
    chat_search_query: String,
    open_message_menu: Option<String>,
    selection_mode: bool,
    selected_messages: HashSet<String>,
    replying_to: Option<ReplyTarget>,
    forward_modal: Option<ForwardModalState>,
    delete_modal: Option<DeleteModalState>,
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
    right_panel: Option<RightPanel>,
    previous_right_panel: Option<RightPanel>,
    photo_lightbox: Option<PhotoLightboxState>,
    media_lightbox: Option<MediaLightboxState>,
    full_photo_handles: HashMap<String, (String, image::Handle)>,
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
            search: String::new(),
            show_new_chat: false,
            new_chat_phone: String::new(),
            sidebar_menu_open: false,
            chat_header_menu_open: false,
            attach_menu_open: false,
            show_chat_search: false,
            chat_search_query: String::new(),
            open_message_menu: None,
            selection_mode: false,
            selected_messages: HashSet::new(),
            replying_to: None,
            forward_modal: None,
            delete_modal: None,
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
            notifications_sound_enabled: true,
            right_panel: None,
            previous_right_panel: None,
            photo_lightbox: None,
            media_lightbox: None,
            full_photo_handles: HashMap::new(),
            banner: None,
            cmd_tx,
            storage,
        };
        app.refresh_avatar_handles();

        (app, Task::none())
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
        Theme::Dark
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
                        keyboard::Key::Character(c)
                            if modifiers.control() && c.as_str().eq_ignore_ascii_case("v") =>
                        {
                            Some(Message::CheckClipboardImagePaste)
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

        if self.active_chat_has_animated_sticker() {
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
                if let Some(prev) = self.selected_chat.clone()
                    && prev != jid
                    && self.last_composing_sent.remove(&prev).is_some()
                {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid: prev,
                        state: ChatActivityKind::Paused,
                    });
                }
                let had_unread = self
                    .chats
                    .iter()
                    .find(|c| c.jid == jid)
                    .map(|c| c.unread_count > 0)
                    .unwrap_or(false);
                self.selected_chat = Some(jid.clone());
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
                    let _ = self.cmd_tx.send(WaCommand::FetchGroupAvatars { chat_jid: jid });
                } else if !jid.ends_with("@newsletter") {
                    let _ = self.cmd_tx.send(WaCommand::SubscribePresence { jid });
                }
                self.maybe_auto_download_active_chat();
                return Task::batch([
                    self.queue_media_decodes_for_active_chat(),
                    self.queue_animated_stickers_for_active_chat(),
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
                self.sidebar_menu_open = false;
            }
            Message::DraftChanged(value) => {
                self.draft = value;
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
            Message::SendMessage => {
                let text = self.draft.trim().to_string();
                if let Some(chat_jid) = self.selected_chat.clone() {
                    if let Some((message_id, original_body)) = self.editing_target.take() {
                        if !text.is_empty() && text != original_body.trim() {
                            let _ = self.cmd_tx.send(WaCommand::EditMessage {
                                chat_jid: chat_jid.clone(),
                                message_id,
                                new_text: text,
                            });
                        }
                        self.draft.clear();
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
                        self.draft.clear();
                        if self.last_composing_sent.remove(&chat_jid).is_some() {
                            let _ = self.cmd_tx.send(WaCommand::SendChatState {
                                chat_jid,
                                state: ChatActivityKind::Paused,
                            });
                        }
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
                self.open_message_menu = None;
            }
            Message::ToggleChatHeaderMenu => {
                self.chat_header_menu_open = !self.chat_header_menu_open;
                self.sidebar_menu_open = false;
                self.attach_menu_open = false;
                self.open_message_menu = None;
            }
            Message::ToggleAttachMenu => {
                self.attach_menu_open = !self.attach_menu_open;
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.open_message_menu = None;
            }
            Message::ToggleChatSearch => {
                self.show_chat_search = !self.show_chat_search;
                self.chat_header_menu_open = false;
                if !self.show_chat_search {
                    self.chat_search_query.clear();
                }
            }
            Message::ChatSearchChanged(value) => {
                self.chat_search_query = value;
            }
            Message::ToggleMessageMenu(msg_id) => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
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
                self.open_message_menu = None;
            }
            Message::Noop => {}
            Message::KeyEscape => {
                if let Some(mut modal) = self.video_modal.take() {
                    modal.player.stop();
                } else if self.media_lightbox.take().is_some() {
                } else if self.photo_lightbox.take().is_some() {
                } else if self.send_preview.take().is_some() {
                } else if self.forward_modal.take().is_some() {
                } else if self.delete_modal.take().is_some() {
                } else if let Some(rec) = self.voice_recorder.take() {
                    rec.cancel();
                    if let Some(chat_jid) = self.selected_chat.clone() {
                        let _ = self.cmd_tx.send(WaCommand::SendChatState {
                            chat_jid,
                            state: ChatActivityKind::Paused,
                        });
                    }
                } else if self.editing_target.take().is_some() {
                    self.draft.clear();
                } else if self.attach_menu_open
                    || self.sidebar_menu_open
                    || self.chat_header_menu_open
                    || self.open_message_menu.is_some()
                {
                    self.attach_menu_open = false;
                    self.sidebar_menu_open = false;
                    self.chat_header_menu_open = false;
                    self.open_message_menu = None;
                } else if self.show_new_chat {
                    self.show_new_chat = false;
                    self.new_chat_phone.clear();
                }
            }
            Message::KeySpace => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.toggle_play();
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
                });
            }
            Message::CloseMediaLightbox => {
                self.media_lightbox = None;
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
                    self.draft = body;
                }
            }
            Message::CancelEdit => {
                self.editing_target = None;
                self.draft.clear();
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
                self.notifications_sound_enabled = !self.notifications_sound_enabled;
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
                        source_chat_jid: chat_jid,
                        message_ids: vec![msg_id],
                        search: String::new(),
                        selected_targets: HashSet::new(),
                    });
                }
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
                        self.forward_modal = Some(ForwardModalState {
                            source_chat_jid: chat_jid,
                            message_ids: ids,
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
                    if !targets.is_empty() && !modal.message_ids.is_empty() {
                        let _ = self.cmd_tx.send(WaCommand::ForwardMessages {
                            source_chat_jid: modal.source_chat_jid,
                            message_ids: modal.message_ids,
                            target_chat_jids: targets,
                        });
                        self.selection_mode = false;
                        self.selected_messages.clear();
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

    fn clear_chat_transient_ui(&mut self) {
        self.open_message_menu = None;
        self.chat_header_menu_open = false;
        self.attach_menu_open = false;
        self.show_chat_search = false;
        self.chat_search_query.clear();
        self.selection_mode = false;
        self.selected_messages.clear();
        self.replying_to = None;
        self.editing_target = None;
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
                        notify::notify_incoming_message(title, &notif_body);
                        if self.notifications_sound_enabled {
                            notify::play_notification_chime();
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
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(chats) = store.load_chats()
                {
                    self.chats = chats;
                }
                self.refresh_avatar_handles();
                if let Some(selected) = self.selected_chat.clone() {
                    self.load_messages_for(&selected);
                    self.maybe_auto_download_active_chat();
                    return Task::batch([
                        self.queue_media_decodes_for_active_chat(),
                        self.queue_animated_stickers_for_active_chat(),
                    ]);
                }
            }
            WaEvent::AvatarUpdated { jid, path } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                    chat.avatar_path = path.clone();
                }
                if let Some(p) = path {
                    let handle = image::Handle::from_path(&p);
                    self.avatar_handles.insert(jid.clone(), (p.clone(), handle.clone()));
                    self.sender_avatars.insert(jid, (p, handle));
                } else {
                    self.avatar_handles.remove(&jid);
                    self.sender_avatars.remove(&jid);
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
            WaEvent::PollUpdated { .. }
            | WaEvent::MessageStarred { .. }
            | WaEvent::MessagePinned { .. }
            | WaEvent::GroupInviteLinkLoaded { .. }
            | WaEvent::ChatActionFeedback(_) => {}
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
        if self.animated_stickers.len() > 24 {
            let active = self.active_chat_sticker_paths();
            self.animated_stickers.retain(|k, _| active.contains(k));
        }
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
        msgs.iter()
            .filter(|m| !m.is_deleted)
            .filter_map(|m| {
                let media = m.media.as_ref()?;
                if media.kind == ChatMediaKind::Sticker
                    && media.is_animated
                    && media.download_state == MediaDownloadState::Ready
                {
                    media.local_path.clone()
                } else {
                    None
                }
            })
            .collect()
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
                    text(msg).size(13).color(TEXT_PRIMARY).width(Length::Fill),
                    button(icons::icon(icons::CLOSE, 16.0, TEXT_PRIMARY))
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

        // Backdrop para fechar menus suspensos ao clicar fora (inclui menu ⋮ e menu + de anexos)
        if self.sidebar_menu_open
            || self.chat_header_menu_open
            || self.attach_menu_open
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

        if let Some(msg_id) = &self.open_message_menu {
            layers = layers.push(self.view_message_context_overlay(msg_id));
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

        if let Some(video) = &self.video_modal {
            layers = layers.push(self.view_video_modal(video));
        }

        if let Some(lightbox) = &self.photo_lightbox {
            layers = layers.push(self.view_photo_lightbox(lightbox));
        }

        if self.is_dragging_file && self.selected_chat.is_some() {
            layers = layers.push(self.view_drag_drop_overlay());
        }

        layers.into()
    }

    fn should_show_pairing_screen(&self) -> bool {
        matches!(self.status, ConnectionStatus::AwaitingQr)
            || (matches!(self.status, ConnectionStatus::LoggedOut) && self.chats.is_empty())
            || (matches!(self.status, ConnectionStatus::Connecting) && self.chats.is_empty())
    }

    fn view_pairing(&self) -> Element<'_, Message> {
        let header = column![
            text("WhatsApp Rustlevin").size(26).color(TEXT_PRIMARY),
            text("Cliente desktop nativo em Rust").size(13).color(TEXT_MUTED),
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
                text("Sessão encerrada.").size(15).color(TEXT_PRIMARY),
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
                    .color(TEXT_MUTED),
            )
            .padding(48)
            .into()
        };

        let instructions = column![
            text("Como conectar:").size(13).color(ACCENT_BRIGHT),
            text("1. Abra o WhatsApp no seu celular")
                .size(13)
                .color(TEXT_PRIMARY),
            text("2. Vá em Aparelhos conectados → Conectar aparelho")
                .size(13)
                .color(TEXT_PRIMARY),
            text("3. Aponte a câmera para o QR Code acima")
                .size(13)
                .color(TEXT_PRIMARY),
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
        let mut layout = row![
            self.view_rail(),
            v_divider(),
            self.view_sidebar(),
            v_divider(),
            self.view_chat_panel(),
        ];

        if let Some(panel) = &self.right_panel {
            layout = layout
                .push(v_divider())
                .push(self.view_right_panel(panel));
        }

        layout.width(Length::Fill).height(Length::Fill).into()
    }

    fn view_rail(&self) -> Element<'_, Message> {
        let unread_chats_count = self.chats.iter().filter(|c| c.unread_count > 0).count();
        let status_dot_color = match &self.status {
            ConnectionStatus::Connected => ACCENT,
            ConnectionStatus::Connecting | ConnectionStatus::AwaitingQr => STATUS_WARN,
            ConnectionStatus::Disconnected(_) | ConnectionStatus::LoggedOut => DANGER,
        };

        let chats_active = self.filter == ChatFilter::All;
        let unread_active = self.filter == ChatFilter::Unread;
        let groups_active = self.filter == ChatFilter::Groups;

        let chats_btn_inner: Element<'_, Message> = if unread_chats_count > 0 {
            let badge_text = if unread_chats_count > 99 {
                "99+".to_string()
            } else {
                unread_chats_count.to_string()
            };
            Stack::new()
                .width(Length::Fixed(40.0))
                .height(Length::Fixed(40.0))
                .push(
                    container(icons::icon(
                        icons::CHATS,
                        20.0,
                        if chats_active {
                            TEXT_PRIMARY
                        } else {
                            TEXT_MUTED
                        },
                    ))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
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
        } else {
            container(icons::icon(
                icons::CHATS,
                20.0,
                if chats_active {
                    TEXT_PRIMARY
                } else {
                    TEXT_MUTED
                },
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        };

        let chats_btn = button(chats_btn_inner)
            .on_press(Message::SetFilter(ChatFilter::All))
            .width(Length::Fixed(40.0))
            .height(Length::Fixed(40.0))
            .padding(0)
            .style(move |_, status| rail_button_style(chats_active, status));

        let unread_btn = button(
            container(icons::icon(
                icons::UNREAD,
                20.0,
                if unread_active {
                    TEXT_PRIMARY
                } else {
                    TEXT_MUTED
                },
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .on_press(Message::SetFilter(ChatFilter::Unread))
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0))
        .padding(0)
        .style(move |_, status| rail_button_style(unread_active, status));

        let groups_btn = button(
            container(icons::icon(
                icons::GROUPS,
                21.0,
                if groups_active {
                    TEXT_PRIMARY
                } else {
                    TEXT_MUTED
                },
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .on_press(Message::SetFilter(ChatFilter::Groups))
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0))
        .padding(0)
        .style(move |_, status| rail_button_style(groups_active, status));

        let mut col = column![chats_btn, unread_btn, groups_btn]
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
                    container(icons::icon(icons::REFRESH, 18.0, TEXT_MUTED))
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

        col = col.push(
            button(
                container(icons::icon(icons::LOGOUT, 18.0, TEXT_MUTED))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .on_press(Message::Logout)
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(38.0))
            .padding(0)
            .style(icon_ghost_button_style),
        );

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

        let header = container(
            row![
                text("Conversas").size(20).color(TEXT_PRIMARY),
                Space::new().width(Length::Fill),
                button(
                    container(icons::icon(icons::MORE_VERT, 20.0, TEXT_MUTED))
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
                icons::icon(icons::SEARCH, 16.0, TEXT_MUTED),
                text_input("Pesquisar ou começar uma nova conversa", &self.search)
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

        // Chips de filtro: Tudo | Não lidas | Favoritas | Grupos
        let unread_chats_count = self.chats.iter().filter(|c| c.unread_count > 0).count();
        let groups_count = self.chats.iter().filter(|c| c.is_group).count();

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

        for chat in &self.chats {
            match self.filter {
                ChatFilter::All => {}
                ChatFilter::Unread if chat.unread_count == 0 => continue,
                ChatFilter::Favorites if !chat.is_favorite => continue,
                ChatFilter::Groups if !chat.is_group => continue,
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
            let preview = if clean_last_message.is_empty() {
                "Sem mensagens ainda".to_string()
            } else if chat.is_group
                && let Some(sender) = chat
                    .last_sender_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            {
                let clean_sender = collapse_preview_whitespace(sender);
                truncate_chars(&format!("{clean_sender}: {clean_last_message}"), 33)
            } else {
                truncate_chars(&clean_last_message, 32)
            };

            let mut top_row = row![
                container(
                    text(truncate_chars(&collapse_preview_whitespace(&chat.name), 26))
                        .size(14.5)
                        .color(TEXT_PRIMARY)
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
                            TEXT_MUTED
                        }),
                );
            }

            let mut bottom_row = row![].align_y(Alignment::Center).spacing(4);
            if show_dm_check {
                bottom_row =
                    bottom_row.push(receipt_tick_icon(chat.last_message_status, 14.0, TEXT_MUTED));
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
            } else {
                bottom_row = bottom_row.push(
                    container(
                        text(preview)
                            .size(12.5)
                            .color(TEXT_MUTED)
                            .wrapping(text::Wrapping::None)
                    )
                    .width(Length::Fill)
                    .clip(true),
                );
            }

            if chat.is_muted {
                bottom_row = bottom_row.push(icons::icon(icons::MUTE, 14.0, TEXT_SUBTLE));
            }
            if chat.is_pinned {
                bottom_row = bottom_row.push(icons::icon(icons::PIN, 14.0, TEXT_SUBTLE));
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

            let avatar = self.view_avatar(&chat.jid, &chat.name, chat.is_group, 46.0, false);
            let text_col = column![top_row, bottom_row].spacing(3).width(Length::Fill);
            let item_content = row![avatar, text_col]
                .spacing(12)
                .align_y(Alignment::Center)
                .width(Length::Fill);

            let btn = button(item_content)
                .on_press(Message::SelectChat(chat.jid.clone()))
                .padding([8, 10])
                .width(Length::Fill)
                .style(move |_theme, status| chat_item_style(is_selected, status));

            chat_list = chat_list.push(btn);
        }

        if visible_count == 0 {
            let empty_msg = match self.filter {
                ChatFilter::Unread => "Nenhuma conversa não lida.",
                ChatFilter::Favorites => "Nenhuma conversa favorita sincronizada.",
                ChatFilter::Groups => "Nenhum grupo encontrado.",
                ChatFilter::All if self.chats.is_empty() => {
                    "Nenhuma conversa ainda.\nClique em '+' para começar."
                }
                ChatFilter::All => "Nenhuma conversa encontrada.",
            };
            chat_list = chat_list.push(
                container(text(empty_msg).size(13).color(TEXT_MUTED))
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
            TEXT_MUTED
        }))
        .on_press(Message::SetFilter(target))
        .padding([5, 11])
        .style(move |_, status| chip_style(active, status))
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

    fn view_chat_panel(&self) -> Element<'_, Message> {
        let Some(selected_jid) = &self.selected_chat else {
            return container(
                column![
                    container(icons::icon(icons::CHATS, 32.0, TEXT_MUTED))
                        .width(Length::Fixed(68.0))
                        .height(Length::Fixed(68.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(|_| container::Style {
                            background: Some(Background::Color(BG_SURFACE)),
                            border: Border {
                                color: BORDER_SUBTLE,
                                width: 1.0,
                                radius: 34.0.into(),
                            },
                            ..Default::default()
                        }),
                    Space::new().height(6.0),
                    text("WhatsApp Rustlevin").size(24).color(TEXT_PRIMARY),
                    text("Selecione uma conversa à esquerda para começar.")
                        .size(13.5)
                        .color(TEXT_MUTED),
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
                    .color(TEXT_PRIMARY)
                    .wrapping(text::Wrapping::None),
                text(sub)
                    .size(11.5)
                    .color(if is_green { ACCENT_BRIGHT } else { TEXT_MUTED })
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(1)
            .width(Length::Fill)
            .into()
        } else {
            text(chat_title)
                .size(15.5)
                .color(TEXT_PRIMARY)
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
                            TEXT_MUTED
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
                    container(icons::icon(icons::MORE_VERT, 19.0, TEXT_MUTED))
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
            let search_bar = container(
                row![
                    icons::icon(icons::SEARCH, 16.0, TEXT_MUTED),
                    text_input("Buscar nesta conversa...", &self.chat_search_query)
                        .on_input(Message::ChatSearchChanged)
                        .padding([6, 4])
                        .size(13)
                        .style(borderless_input_style)
                        .width(Length::Fill),
                    button(icons::icon(icons::CLOSE, 16.0, TEXT_MUTED))
                        .on_press(Message::ToggleChatSearch)
                        .padding(4)
                        .style(icon_ghost_button_style),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([6, 18])
            .style(header_style);
            panel_col = panel_col.push(search_bar).push(h_divider());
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
                    icons::icon(icons::HISTORY, 14.0, if fetching_older { TEXT_SUBTLE } else { TEXT_MUTED }),
                    text(history_label)
                        .size(11.5)
                        .color(if fetching_older { TEXT_SUBTLE } else { TEXT_MUTED }),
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
                container(text(empty_text).size(13).color(TEXT_MUTED))
                    .padding(24)
                    .align_x(Alignment::Center)
                    .width(Length::Fill),
            );
        } else {
            let mut last_date: Option<NaiveDate> = None;
            let mut last_sender: Option<(&str, bool)> = None;

            for msg in filtered_messages {
                let mut date_changed = false;
                if let Some(dt) = Local.timestamp_opt(msg.timestamp, 0).single() {
                    let msg_date = dt.date_naive();
                    if last_date != Some(msg_date) {
                        last_date = Some(msg_date);
                        last_sender = None;
                        date_changed = true;
                        let label = format_date_separator(msg.timestamp, now_date);
                        if !label.is_empty() {
                            msg_col = msg_col.push(
                                container(
                                    container(text(label).size(11.5).color(TEXT_MUTED))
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
                    last_sender != Some((msg.sender.as_str(), msg.from_me));
                let show_sender_header = is_group && !msg.from_me && is_first_in_group;

                if !date_changed {
                    let gap = if is_first_in_group { 9.0 } else { 2.5 };
                    msg_col = msg_col.push(Space::new().height(gap));
                }

                last_sender = Some((msg.sender.as_str(), msg.from_me));

                msg_col = msg_col.push(self.view_message_item(
                    msg,
                    is_group,
                    show_sender_header,
                    is_first_in_group,
                ));
            }
        }

        let scroll_area = scrollable(msg_col)
            .id(chat_scroll_id())
            .direction(thin_scrollbar_direction())
            .anchor_bottom()
            .style(thin_scrollable_style)
            .height(Length::Fill)
            .width(Length::Fill);

        panel_col = panel_col.push(
            container(scroll_area)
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
                                .color(TEXT_MUTED),
                        ]
                        .spacing(1)
                        .width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, TEXT_MUTED))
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
                                .color(TEXT_MUTED),
                        ]
                        .spacing(1)
                        .width(Length::Fill),
                        button(icons::icon(icons::CLOSE, 18.0, TEXT_MUTED))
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

            let composer_widget: Element<'_, Message> = if let Some(ref rec) = self.voice_recorder {
                self.view_recording_bar(rec)
            } else {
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

                container(
                    row![
                        button(
                            container(icons::icon(
                                icons::ATTACH,
                                19.0,
                                if self.attach_menu_open {
                                    ACCENT_BRIGHT
                                } else {
                                    TEXT_MUTED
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
                        text_input("Digite uma mensagem", &self.draft)
                            .on_input(Message::DraftChanged)
                            .on_submit(Message::SendMessage)
                            .padding([9, 8])
                            .size(14)
                            .style(borderless_input_style)
                            .width(Length::Fill),
                        action_btn,
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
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
                TEXT_MUTED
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
                            .color(TEXT_MUTED),
                    ]
                    .spacing(1)
                    .padding([4, 8]),
                ]
                .align_y(Alignment::Center),
            )
            .style(move |_| container::Style {
                background: Some(Background::Color(if from_me {
                    BG_QUOTE_OUT
                } else {
                    BG_QUOTE_IN
                })),
                border: Border {
                    radius: 6.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            });
            bubble_inner = bubble_inner.push(quote_box);
        }

        let mut meta_inline = row![].spacing(3).align_y(Alignment::Center);
        let meta_color = if msg.from_me {
            Color::from_rgba(0.945, 0.949, 0.953, 0.62)
        } else {
            TEXT_MUTED
        };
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
                text(deleted_label).size(13).color(TEXT_MUTED),
                meta_inline,
            ]
            .spacing(10)
            .align_y(Alignment::End)
            .into()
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
            row![
                text(&msg.body).size(14).color(TEXT_PRIMARY),
                meta_inline,
            ]
            .spacing(10)
            .align_y(Alignment::End)
            .into()
        };
        bubble_inner = bubble_inner.push(body_widget);

        let from_me = msg.from_me;
        let bubble_card: Element<'a, Message> = if is_sticker_msg {
            container(bubble_inner)
                .padding([2, 4])
                .max_width(bubble_max_width)
                .into()
        } else if is_visual_media {
            container(bubble_inner)
                .padding([5, 5])
                .max_width(bubble_max_width)
                .style(move |_| bubble_style(from_me, is_first_in_group))
                .into()
        } else {
            container(bubble_inner)
                .padding([6, 10])
                .max_width(bubble_max_width)
                .style(move |_| bubble_style(from_me, is_first_in_group))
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

        let menu_btn = button(
            container(icons::icon(
                icons::MORE_VERT,
                15.0,
                if menu_open {
                    TEXT_PRIMARY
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
        .style(move |_, status| message_more_button_style(menu_open, status));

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
            .style(move |_| checkbox_style(is_selected));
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
                TEXT_PRIMARY,
                Message::OpenMessageInfo(msg.id.clone()),
            ));
        }

        if !msg.is_deleted {
            items = items.push(menu_action_item(
                icons::REPLY,
                "Responder",
                TEXT_PRIMARY,
                Message::StartReply(msg.id.clone()),
            ));
            if can_edit_message(msg, Utc::now().timestamp()) {
                items = items.push(menu_action_item(
                    icons::EDIT,
                    "Editar",
                    TEXT_PRIMARY,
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
                    TEXT_PRIMARY,
                    Message::CopyText(payload),
                ));
            }
            items = items.push(menu_action_item(
                icons::FORWARD,
                "Encaminhar",
                TEXT_PRIMARY,
                Message::OpenForwardForMessage(msg.id.clone()),
            ));
        }

        items = items.push(menu_action_item(
            icons::SELECT,
            "Selecionar",
            TEXT_PRIMARY,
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
                icons::icon(icons::FORWARD, 16.0, if has_forwardable { Color::BLACK } else { TEXT_SUBTLE }),
                text("Encaminhar").size(13).color(if has_forwardable { Color::BLACK } else { TEXT_SUBTLE }),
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
                icons::icon(icons::TRASH, 16.0, if has_any { DANGER } else { TEXT_SUBTLE }),
                text("Apagar").size(13).color(if has_any { DANGER } else { TEXT_SUBTLE }),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([8, 16])
        .style(move |_, status| danger_outline_button_style(has_any, status));
        if has_any {
            delete_btn = delete_btn.on_press(Message::OpenDeleteForSelected);
        }

        container(
            row![
                button(icons::icon(icons::CLOSE, 18.0, TEXT_MUTED))
                    .on_press(Message::ExitSelectionMode)
                    .padding(6)
                    .style(icon_ghost_button_style),
                text(label).size(14).color(TEXT_PRIMARY),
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
        let (sound_icon, sound_label) = if self.notifications_sound_enabled {
            (icons::BELL_OFF, "Silenciar sons")
        } else {
            (icons::BELL, "Ativar sons")
        };
        let menu = container(
            column![
                menu_action_item(
                    sound_icon,
                    sound_label,
                    TEXT_PRIMARY,
                    Message::ToggleNotificationSound,
                ),
                menu_action_item(icons::REFRESH, "Reconectar", TEXT_PRIMARY, Message::Reconnect),
                menu_action_item(icons::LOGOUT, "Sair da conta", DANGER, Message::Logout),
            ]
            .spacing(2)
            .padding(6),
        )
        .width(Length::Fixed(196.0))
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
                    TEXT_PRIMARY,
                    Message::OpenGroupInfo(selected_jid.clone()),
                ));
            } else {
                items = items.push(menu_action_item(
                    icons::INFO,
                    "Dados do contato",
                    TEXT_PRIMARY,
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
            TEXT_PRIMARY,
            Message::EnterSelectionMode(None),
        ));
        items = items.push(menu_action_item(
            icons::CLOSE,
            "Fechar conversa",
            TEXT_PRIMARY,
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
                    container(icons::icon(icons::BACK, 19.0, TEXT_PRIMARY))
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
            .push(text(title).size(15.5).color(TEXT_PRIMARY).width(Length::Fill))
            .push(
                button(
                    container(icons::icon(icons::CLOSE, 18.0, TEXT_MUTED))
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
                    .color(TEXT_PRIMARY),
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
            .style(|_| bubble_style(true, true));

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
                    receipt_tick_icon(msg.status, 17.0, TEXT_MUTED),
                    text(status_label)
                        .size(12.5)
                        .color(if msg.status.is_read_or_played() {
                            RECEIPT_BLUE
                        } else {
                            TEXT_MUTED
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
                    .color(TEXT_PRIMARY),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8);

        if read_entries.is_empty() {
            read_col = read_col.push(
                text("Nenhuma confirmação de visualização ainda.")
                    .size(12)
                    .color(TEXT_SUBTLE),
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
                icons::icon(icons::DOUBLE_CHECK, 16.0, TEXT_MUTED),
                text(format!("Entregue a ({})", delivered_entries.len()))
                    .size(13)
                    .color(TEXT_PRIMARY),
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
            deliv_col = deliv_col.push(text(empty_msg).size(12).color(TEXT_SUBTLE));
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
                    .color(TEXT_PRIMARY)
                    .wrapping(text::Wrapping::None),
                text(subtitle)
                    .size(11)
                    .color(TEXT_MUTED)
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
                icons::icon(icons::EXPAND, 12.0, TEXT_SUBTLE),
                text("Clique na foto para ampliar")
                    .size(10.5)
                    .color(TEXT_SUBTLE),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            text(&data.display_name)
                .size(18.5)
                .color(TEXT_PRIMARY),
        ]
        .spacing(6)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        if let Some(phone) = &data.phone_number {
            if phone != &data.display_name {
                hero = hero.push(text(phone).size(13).color(TEXT_MUTED));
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
                        text(about).size(13).color(TEXT_PRIMARY),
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
                        .color(TEXT_SUBTLE),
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
                text("Mídias, links e documentos").size(12.5).color(TEXT_PRIMARY),
                Space::new().width(Length::Fill),
                text(&data.shared_scope_label).size(10.5).color(TEXT_SUBTLE),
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
                    .color(TEXT_PRIMARY),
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
                                .color(TEXT_PRIMARY)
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

        let hero = column![
            clickable_avatar,
            row![
                icons::icon(icons::EXPAND, 12.0, TEXT_SUBTLE),
                text("Clique na foto para ampliar")
                    .size(10.5)
                    .color(TEXT_SUBTLE),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            text(&data.name).size(18.5).color(TEXT_PRIMARY),
            text(count_label).size(12.5).color(TEXT_MUTED),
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

        if let Some(desc) = &data.description {
            body_col = body_col.push(
                container(
                    column![
                        text("Descrição").size(11.5).color(ACCENT_BRIGHT),
                        text(desc).size(12.5).color(TEXT_PRIMARY),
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
                    text("Sincronizando participantes e descrição...")
                        .size(11.5)
                        .color(TEXT_SUBTLE),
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
                        .color(TEXT_SUBTLE),
                );
            } else {
                for p in &data.participants {
                    let av = self.view_avatar(&p.jid, &p.display_name, false, 34.0, true);
                    let mut top = row![
                        text(truncate_chars(&p.display_name, 22))
                            .size(13)
                            .color(TEXT_PRIMARY)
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
                                    background: Some(Background::Color(BG_CHIP_ACTIVE)),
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
                                    .color(TEXT_MUTED)
                                    .wrapping(text::Wrapping::None),
                            );
                        }
                    }

                    members_col = members_col.push(
                        button(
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
                        .style(menu_item_style),
                    );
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
                        .color(TEXT_SUBTLE)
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
                            container(icons::icon(fallback_icon, 24.0, TEXT_MUTED))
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
                        .color(TEXT_SUBTLE)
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
                                        background: Some(Background::Color(BG_SURFACE)),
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
                                    .color(TEXT_MUTED),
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
                        .color(TEXT_SUBTLE)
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
                                button(text("Salvar como").size(10.5).color(TEXT_PRIMARY))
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
                                    icons::icon(icons::DOWNLOAD, 12.0, TEXT_PRIMARY),
                                    text("Baixar").size(10.5).color(TEXT_PRIMARY),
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
                                            .color(TEXT_PRIMARY),
                                        text(meta_parts.join(" · "))
                                            .size(10.5)
                                            .color(TEXT_MUTED),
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
            button(icons::icon(icons::CLOSE, 18.0, TEXT_MUTED))
                .on_press(Message::CancelForward)
                .padding(4)
                .style(icon_ghost_button_style),
            text(if modal.message_ids.len() == 1 {
                "Encaminhar mensagem".to_string()
            } else {
                format!("Encaminhar {} mensagens", modal.message_ids.len())
            })
            .size(16)
            .color(TEXT_PRIMARY),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        let search_box = container(
            row![
                icons::icon(icons::SEARCH, 16.0, TEXT_MUTED),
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
            .style(move |_| checkbox_style(selected));

            let av = self.view_avatar(&chat.jid, &chat.name, chat.is_group, 38.0, false);
            let item = button(
                row![
                    checkbox,
                    av,
                    column![
                        text(&chat.name).size(14).color(TEXT_PRIMARY),
                        text(
                            chat_subtitle(chat)
                                .unwrap_or_else(|| if chat.is_group {
                                    "Grupo".to_string()
                                } else {
                                    String::new()
                                })
                        )
                        .size(11.5)
                        .color(TEXT_MUTED),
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
            .style(move |_, status| chat_item_style(selected, status));

            list = list.push(item);
        }

        let target_count = modal.selected_targets.len();
        let can_send = target_count > 0;
        let mut send_btn = button(
            row![
                icons::icon(icons::SEND, 16.0, if can_send { Color::BLACK } else { TEXT_SUBTLE }),
                text("Encaminhar")
                    .size(13)
                    .color(if can_send { Color::BLACK } else { TEXT_SUBTLE }),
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
            .color(TEXT_MUTED),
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
                container(text("Apagar para mim").size(13.5).color(TEXT_PRIMARY))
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
                text(title).size(17).color(TEXT_PRIMARY),
                text(if modal.can_delete_for_everyone {
                    "Escolha se deseja apagar somente neste dispositivo ou para todos na conversa."
                } else {
                    "Esta mensagem será removida da sua conversa."
                })
                .size(13)
                .color(TEXT_MUTED),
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
            container(icons::icon(icons::STICKER, 42.0, TEXT_MUTED))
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
            container(icons::icon(icon_bytes, 38.0, TEXT_SUBTLE))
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
                .color(TEXT_PRIMARY)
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
        let menu = container(
            column![
                menu_action_item(
                    icons::IMAGE,
                    "Foto ou vídeo",
                    TEXT_PRIMARY,
                    Message::PickMediaFile { sticker: false },
                ),
                menu_action_item(
                    icons::DOCUMENT,
                    "Documento",
                    TEXT_PRIMARY,
                    Message::PickDocumentFile,
                ),
                menu_action_item(
                    icons::STICKER,
                    "Figurinha",
                    TEXT_PRIMARY,
                    Message::PickMediaFile { sticker: true },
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
            button(icons::icon(icons::CLOSE, 18.0, TEXT_MUTED))
                .on_press(Message::CancelSendPreview)
                .padding(4)
                .style(icon_ghost_button_style),
            text(title).size(16).color(TEXT_PRIMARY).width(Length::Fill),
            text(format_file_size(preview.file_size))
                .size(11.5)
                .color(TEXT_MUTED),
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
                            .color(TEXT_PRIMARY),
                        text(format_file_size(preview.file_size))
                            .size(12)
                            .color(TEXT_MUTED),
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
                        .color(TEXT_PRIMARY),
                    text(format_file_size(preview.file_size))
                        .size(11.5)
                        .color(TEXT_MUTED),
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

        let top_bar = row![
            text(truncate_chars(&lb.file_name, 48))
                .size(14.5)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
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
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .padding([14, 24]);

        let img_elem = mouse_area(
            image(lb.handle.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Contain),
        )
        .on_press(Message::Noop);

        let mut fg = column![
            top_bar,
            container(img_elem)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([8, 36])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        if let Some(ref cap) = lb.caption
            && !cap.trim().is_empty()
        {
            fg = fg.push(
                container(
                    text(cap.as_str()).size(13.5).color(TEXT_PRIMARY),
                )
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
                    .color(TEXT_PRIMARY)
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
            MediaDownloadState::Downloading => container(icons::icon(icons::CLOCK, 18.0, TEXT_MUTED))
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

        let mut top_row = row![lead_btn, waveform_row]
            .spacing(8)
            .align_y(Alignment::Center);

        if is_ready {
            let speed_label = format_audio_speed_label(speed);
            let mut speed_btn = button(
                text(speed_label)
                    .size(10.5)
                    .color(if is_active {
                        Color::WHITE
                    } else {
                        TEXT_MUTED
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
                .color(TEXT_MUTED)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        if let Some(hint) = state_hint {
            bottom_row = bottom_row.push(
                text(hint)
                    .size(10.0)
                    .color(TEXT_SUBTLE)
                    .wrapping(text::Wrapping::None),
            );
        }
        bottom_row = bottom_row.push(Space::new().width(Length::Fill));
        bottom_row = bottom_row.push(meta_inline);

        column![top_row, bottom_row]
            .spacing(4)
            .width(Length::Fixed(248.0))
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
                        .color(TEXT_PRIMARY),
                    text(sub_parts.join(" · "))
                        .size(11.0)
                        .color(TEXT_MUTED)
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
                BG_QUOTE_OUT
            } else {
                BG_QUOTE_IN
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
                                    icons::icon(icons::SAVE, 13.0, TEXT_PRIMARY),
                                    text("Salvar como").size(11.5).color(TEXT_PRIMARY),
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
                        .color(TEXT_MUTED),
                );
            }
            MediaDownloadState::NeedsPhoneSync => {
                actions = actions.push(
                    button(
                        row![
                            icons::icon(icons::HISTORY, 13.0, TEXT_PRIMARY),
                            text("Carregar do celular").size(11.5).color(TEXT_PRIMARY),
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
                            icons::icon(icons::RETRY, 13.0, TEXT_PRIMARY),
                            text("Tentar novamente").size(11.5).color(TEXT_PRIMARY),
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
            col = col.push(text(cap).size(13.0).color(TEXT_PRIMARY));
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
        let mut r = row![icons::icon(icons::SMILE, 15.0, TEXT_SUBTLE)]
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
                    .style(move |_, status| quick_reaction_button_style(active, status)),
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
                button(text(label).size(12.0).color(TEXT_PRIMARY))
                    .on_press(Message::ToggleReaction {
                        message_id: msg.id.clone(),
                        emoji: reaction.emoji.clone(),
                    })
                    .padding([2, 7])
                    .style(move |_, status| reaction_pill_button_style(active, status)),
            );
        }
        pills.into()
    }

    fn view_drag_drop_overlay(&self) -> Element<'_, Message> {
        let card = container(
            column![
                icons::icon(icons::DOCUMENT, 44.0, ACCENT_BRIGHT),
                text("Solte aqui para enviar")
                    .size(20)
                    .color(TEXT_PRIMARY),
                text("Imagem, vídeo ou documento")
                    .size(13)
                    .color(TEXT_MUTED),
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
            .color(if active { ACCENT_BRIGHT } else { TEXT_MUTED }),
    )
    .on_press(Message::SetInfoTab(target))
    .padding([5, 8])
    .style(move |_, status| chip_style(active, status))
    .into()
}

fn info_section_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_RAIL)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..Default::default()
    }
}

fn shared_item_row_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SIDEBAR)),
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

fn divider_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BORDER_SUBTLE)),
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

fn thin_scrollable_style(_theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let scroller_color = match status {
        scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => Color::from_rgba(1.0, 1.0, 1.0, 0.34),
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        } => Color::from_rgba(1.0, 1.0, 1.0, 0.26),
        scrollable::Status::Hovered { .. } => Color::from_rgba(1.0, 1.0, 1.0, 0.14),
        _ => Color::from_rgba(1.0, 1.0, 1.0, 0.08),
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
            background: Background::Color(BG_SURFACE),
            border: Border {
                color: BORDER_SUBTLE,
                width: 1.0,
                radius: 12.0.into(),
            },
            shadow: Shadow::default(),
            icon: TEXT_MUTED,
        },
    }
}

fn chat_canvas_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_CHAT_CANVAS)),
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn rail_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_RAIL)),
        ..Default::default()
    }
}

fn sidebar_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SIDEBAR)),
        ..Default::default()
    }
}

fn header_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_HEADER)),
        ..Default::default()
    }
}

fn reply_bar_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_RAIL)),
        ..Default::default()
    }
}

fn search_pill_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SURFACE)),
        border: Border {
            radius: 18.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn composer_pill_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SURFACE)),
        border: Border {
            radius: 24.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn date_pill_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_DATE_PILL)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

fn menu_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_MENU)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 12.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.5),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..Default::default()
    }
}

fn modal_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_MODAL)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 16.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.6),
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

fn bubble_style(from_me: bool, is_first_in_group: bool) -> container::Style {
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
            BG_BUBBLE_OUT
        } else {
            BG_BUBBLE_IN
        })),
        border: Border {
            radius,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn rail_badge_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(ACCENT_BRIGHT)),
        border: Border {
            color: BG_RAIL,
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

fn checkbox_style(selected: bool) -> container::Style {
    container::Style {
        background: if selected {
            Some(Background::Color(ACCENT))
        } else {
            None
        },
        border: Border {
            color: if selected { ACCENT } else { TEXT_MUTED },
            width: 1.5,
            radius: 11.0.into(),
        },
        ..Default::default()
    }
}

fn rail_button_style(active: bool, status: button::Status) -> button::Style {
    let bg = if active {
        Some(Background::Color(BG_CHAT_ACTIVE))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(BG_CHAT_HOVER))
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

fn icon_ghost_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(BG_CHAT_ACTIVE)),
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: TEXT_MUTED,
        border: Border {
            radius: 17.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn message_more_button_style(open: bool, status: button::Status) -> button::Style {
    let bg = if open || matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(BG_CHAT_ACTIVE))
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

fn chip_style(active: bool, status: button::Status) -> button::Style {
    let bg = if active {
        BG_CHIP_ACTIVE
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        BG_CHAT_ACTIVE
    } else {
        BG_SURFACE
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

fn chat_item_style(is_selected: bool, status: button::Status) -> button::Style {
    let bg = if is_selected {
        BG_CHAT_ACTIVE
    } else {
        match status {
            button::Status::Hovered | button::Status::Pressed => BG_CHAT_HOVER,
            _ => BG_SIDEBAR,
        }
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn menu_item_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(BG_CHAT_ACTIVE)),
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

fn secondary_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => BG_CHAT_ACTIVE,
        _ => BG_SURFACE,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn ghost_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(BG_CHAT_ACTIVE)),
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

fn disabled_pill_button_style(_theme: &Theme, _status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(BG_SURFACE)),
        text_color: TEXT_SUBTLE,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn danger_outline_button_style(enabled: bool, status: button::Status) -> button::Style {
    let bg = if enabled && matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(Color::from_rgba(0.945, 0.361, 0.427, 0.14)))
    } else {
        Some(Background::Color(BG_SURFACE))
    };
    button::Style {
        background: bg,
        border: Border {
            color: if enabled { DANGER } else { BORDER_SUBTLE },
            width: 1.0,
            radius: 20.0.into(),
        },
        ..Default::default()
    }
}

fn borderless_input_style(_theme: &Theme, _status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: ACCENT,
    }
}

fn pill_input_style(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT,
        _ => BORDER_SUBTLE,
    };
    text_input::Style {
        background: Background::Color(BG_SURFACE),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 18.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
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

fn quick_reaction_button_style(active: bool, status: button::Status) -> button::Style {
    let bg = if active {
        Some(Background::Color(BG_CHIP_ACTIVE))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(BG_CHAT_ACTIVE))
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

fn reaction_pill_button_style(active: bool, status: button::Status) -> button::Style {
    let bg = if active {
        BG_CHIP_ACTIVE
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        BG_CHAT_ACTIVE
    } else {
        BG_SURFACE
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: if active { WA_GREEN } else { BORDER_SUBTLE },
            width: 1.0,
            radius: 12.0.into(),
        },
        ..Default::default()
    }
}

fn media_card_frame_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SURFACE)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn media_placeholder_bg_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SIDEBAR)),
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

fn media_grid_cell_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SURFACE)),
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

fn history_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => BG_CHAT_ACTIVE,
        _ => BG_DATE_PILL,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: BORDER_SUBTLE,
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
}
