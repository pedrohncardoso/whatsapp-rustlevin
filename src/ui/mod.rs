mod calls;
mod channels_communities;
mod chat;
mod helpers;
mod media_cache;
mod media_views;
mod modals;
mod panels;
mod rail_sidebar;
mod settings;
mod state;
mod status;
mod theme;
mod update;
mod wa_events;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use iced::event::{self, Event as IcedEvent};
use iced::futures::SinkExt;
use iced::keyboard::{self, key::Named};
use iced::widget::{
    Space, Stack, button, column, container, image, mouse_area, qr_code, row, text, text_editor,
};
use iced::window;
use iced::{
    Alignment, Background, Border, Color, Element, Length, Shadow, Subscription, Task, Theme,
    Vector,
};
use tokio::sync::mpsc;

use crate::audio::VoiceRecorder;
use crate::icons;
use crate::link_preview;
use crate::models::{
    AppSettings, CallLogEntry, ChannelPost, ChannelSummary, Chat, ChatMessage,
    ChatPresenceStatus, CommunitySummary, ConnectionStatus, LinkPreviewData, RecentStickerItem,
    ReplyTarget, StatusContactGroup, WaCommand, WaEvent,
};
use crate::storage::AppStorage;
use crate::wa;

#[allow(unused_imports)]
pub use self::helpers::preview_badge_label;
#[allow(unused_imports)]
pub use self::state::{ChatFilter, InfoTab, Message, PickerTab, RailSection, SendPreviewKind};
use self::state::*;
use self::theme::*;

pub(super) const MESSAGES_DB_PATH: &str = "zap_messages.db";

pub(super) const MESSAGE_LOAD_LIMIT: usize = 200;

pub(super) const MAX_MEDIA_HANDLES: usize = 120;

pub(super) const MAX_MEDIA_DECODE_BATCH: usize = 16;

pub(super) const MEDIA_DECODE_CHUNK_SIZE: usize = 4;

pub(super) const MAX_INLINE_IMAGE_DECODE_SIDE: u32 = 640;

pub(super) const MAX_THUMB_DECODE_SIDE: u32 = 480;

pub(super) const MAX_STICKER_DECODE_SIDE: u32 = 320;

pub(super) const EXTRA_AVATAR_RGBA_SIZE: u32 = 96;

pub(super) const MAX_AUTO_DOWNLOAD_PER_SYNC: usize = 15;

pub(super) const MAX_AUTO_DOWNLOAD_AUDIO_PER_SYNC: usize = 10;

pub(super) const MAX_ANIMATED_STICKER_FRAMES: usize = 30;

pub(super) const MAX_VISIBLE_STICKER_SCAN: usize = 14;

pub(super) const MAX_ACTIVE_ANIMATED_STICKERS: usize = 4;

pub(super) const MAX_CACHED_ANIMATED_STICKERS: usize = 16;

pub(super) const STICKER_TICK_MS: u64 = 120;

pub(super) const VIDEO_TICK_MS: u64 = 33;

pub(super) const STATUS_TICK_MS: u64 = 50;

pub(super) const STATUS_DEFAULT_SECS: f64 = 5.0;

pub(super) const STATUS_QUICK_REACTIONS: [&str; 6] = ["😍", "😂", "😮", "😢", "🙏", "👏"];

pub(super) const AUDIO_TICK_MS: u64 = 100;

pub(super) const PRESENCE_TICK_MS: u64 = 1000;

pub(super) const TYPING_EXPIRY_SECS: u64 = 10;

pub(super) const COMPOSING_THROTTLE_SECS: u64 = 4;

pub(super) const EDIT_WINDOW_SECS: i64 = 900;

pub(super) const AUDIO_WAVEFORM_BARS: usize = 30;

pub(super) const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

pub(super) const MEDIA_MAX_WIDTH: f32 = 280.0;

pub(super) const MEDIA_MAX_HEIGHT: f32 = 320.0;

pub(super) const CHANNEL_MEDIA_MAX_WIDTH: f32 = 460.0;

pub(super) const CHANNEL_MEDIA_MAX_HEIGHT: f32 = 420.0;

pub(super) const STICKER_SIZE: f32 = 156.0;

pub(super) const MEDIA_GRID_CELL: f32 = 92.0;

pub(super) const SIDEBAR_SEARCH_ID: &str = "sidebar_search_input";

pub(super) const CHAT_SEARCH_ID: &str = "chat_search_input";

pub(super) const STATUS_REPLY_ID: &str = "status_reply_input";

pub(super) const RIGHT_PANEL_WIDTH: f32 = 350.0;

pub(super) const CHAT_SCROLL_ID: &str = "chat_messages_scroll";

pub(super) const MAX_LINK_PREVIEWS_PER_CHAT: usize = 10;

pub(super) const RECENT_STICKERS_LIMIT: usize = 36;

pub(super) static EVENT_RX: Mutex<Option<mpsc::UnboundedReceiver<WaEvent>>> = Mutex::new(None);

pub(super) fn wa_event_stream() -> impl iced::futures::Stream<Item = WaEvent> {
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

    pub(in crate::ui) fn palette(&self) -> UiPalette {
        if self.settings.theme_light {
            UiPalette::light()
        } else {
            UiPalette::dark()
        }
    }

    pub(super) fn persist_settings(&self) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
            let _ = store.save_app_settings(&self.settings);
        }
    }

    pub(super) fn show_toast(&mut self, msg: String) -> Task<Message> {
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

    pub(super) fn set_draft_text(&mut self, text: &str) {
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
            Subscription::run(wa_event_stream).map(|e| Message::Wa(Box::new(e))),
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

    pub(super) fn should_show_pairing_screen(&self) -> bool {
        matches!(self.status, ConnectionStatus::AwaitingQr)
            || (matches!(self.status, ConnectionStatus::LoggedOut) && self.chats.is_empty())
            || (matches!(self.status, ConnectionStatus::Connecting) && self.chats.is_empty())
    }

    pub(super) fn view_pairing(&self) -> Element<'_, Message> {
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

    pub(super) fn view_main_layout(&self) -> Element<'_, Message> {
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

}
