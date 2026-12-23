use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{Local, NaiveDate, TimeZone};
use iced::border::Radius;
use iced::futures::SinkExt;
use iced::widget::{
    Space, Stack, button, column, container, image, mouse_area, qr_code, row, scrollable, text,
    text_input,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Shadow, Subscription, Task,
    Theme, Vector,
};
use tokio::sync::mpsc;

use crate::icons;
use crate::models::{
    Chat, ChatMediaKind, ChatMessage, ConnectionStatus, ContactProfileData, GroupInfoData,
    MessageReceiptEntry, MessageReceiptStatus, ReplyTarget, SharedItemsBundle, WaCommand, WaEvent,
    avatar_initials, chat_subtitle, display_name_from_jid, format_chat_list_time,
    format_date_separator, format_receipt_timestamp, is_raw_identifier,
};
use crate::storage::AppStorage;
use crate::wa;

const MESSAGES_DB_PATH: &str = "zap_messages.db";
const MESSAGE_LOAD_LIMIT: usize = 200;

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
    ToggleChatSearch,
    ChatSearchChanged(String),
    ToggleMessageMenu(String),
    CloseOverlays,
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
    messages_by_chat: HashMap<String, Vec<ChatMessage>>,
    selected_chat: Option<String>,
    filter: ChatFilter,
    draft: String,
    search: String,
    show_new_chat: bool,
    new_chat_phone: String,
    sidebar_menu_open: bool,
    chat_header_menu_open: bool,
    show_chat_search: bool,
    chat_search_query: String,
    open_message_menu: Option<String>,
    selection_mode: bool,
    selected_messages: HashSet<String>,
    replying_to: Option<ReplyTarget>,
    forward_modal: Option<ForwardModalState>,
    delete_modal: Option<DeleteModalState>,
    right_panel: Option<RightPanel>,
    previous_right_panel: Option<RightPanel>,
    photo_lightbox: Option<PhotoLightboxState>,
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
            messages_by_chat: HashMap::new(),
            selected_chat: None,
            filter: ChatFilter::All,
            draft: String::new(),
            search: String::new(),
            show_new_chat: false,
            new_chat_phone: String::new(),
            sidebar_menu_open: false,
            chat_header_menu_open: false,
            show_chat_search: false,
            chat_search_query: String::new(),
            open_message_menu: None,
            selection_mode: false,
            selected_messages: HashSet::new(),
            replying_to: None,
            forward_modal: None,
            delete_modal: None,
            right_panel: None,
            previous_right_panel: None,
            photo_lightbox: None,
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
        Subscription::run(wa_event_stream).map(Message::Wa)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Wa(event) => self.handle_wa_event(event),
            Message::SelectChat(jid) => {
                self.selected_chat = Some(jid.clone());
                self.load_messages_for(&jid);
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                    chat.unread_count = 0;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                    let _ = store.mark_chat_read(&jid);
                }
                self.clear_chat_transient_ui();
                if matches!(self.banner, Some((_, false))) {
                    self.banner = None;
                }
                if jid.ends_with("@g.us") {
                    let _ = self.cmd_tx.send(WaCommand::FetchGroupAvatars { chat_jid: jid });
                }
            }
            Message::CloseChat => {
                self.selected_chat = None;
                self.clear_chat_transient_ui();
            }
            Message::SetFilter(filter) => {
                self.filter = filter;
                self.sidebar_menu_open = false;
            }
            Message::DraftChanged(value) => {
                self.draft = value;
            }
            Message::SendMessage => {
                let text = self.draft.trim().to_string();
                if let Some(chat_jid) = self.selected_chat.clone()
                    && !text.is_empty()
                {
                    let reply_to = self.replying_to.take();
                    let _ = self.cmd_tx.send(WaCommand::SendText {
                        chat_jid,
                        text,
                        reply_to,
                    });
                    self.draft.clear();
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
                self.open_message_menu = None;
            }
            Message::ToggleChatHeaderMenu => {
                self.chat_header_menu_open = !self.chat_header_menu_open;
                self.sidebar_menu_open = false;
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
                if self.open_message_menu.as_deref() == Some(msg_id.as_str()) {
                    self.open_message_menu = None;
                } else {
                    self.open_message_menu = Some(msg_id);
                }
            }
            Message::CloseOverlays => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.open_message_menu = None;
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
                self.right_panel = Some(RightPanel::ContactProfile {
                    data,
                    common_gid: common_gid.clone(),
                    tab: InfoTab::Media,
                    loading: true,
                });
                let _ = self.cmd_tx.send(WaCommand::FetchContactProfile { jid, common_gid });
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
                self.right_panel = Some(RightPanel::GroupInfo {
                    data,
                    tab: InfoTab::Members,
                    loading: true,
                });
                let _ = self.cmd_tx.send(WaCommand::FetchGroupInfo { group_jid });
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

    fn clear_chat_transient_ui(&mut self) {
        self.open_message_menu = None;
        self.chat_header_menu_open = false;
        self.show_chat_search = false;
        self.chat_search_query.clear();
        self.selection_mode = false;
        self.selected_messages.clear();
        self.replying_to = None;
        self.right_panel = None;
        self.previous_right_panel = None;
        self.photo_lightbox = None;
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

    fn handle_wa_event(&mut self, event: WaEvent) {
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

                if is_selected
                    && !from_me
                    && let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                {
                    let _ = store.mark_chat_read(&chat_jid);
                }
            }
            WaEvent::MessageSent(message) => {
                let chat_jid = message.chat_jid.clone();
                let preview = message.body.clone();
                let ts = message.timestamp;
                let msg_status = message.status;
                let is_group = chat_jid.ends_with("@g.us");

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
            }
            WaEvent::GroupInfoLoaded(info) => {
                if let Some(RightPanel::GroupInfo { data, loading, .. }) = &mut self.right_panel
                    && data.jid == info.jid
                {
                    *data = info;
                    *loading = false;
                }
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
            }
            WaEvent::MediaStateUpdated { .. } | WaEvent::OlderHistoryLoaded { .. } => {}
            WaEvent::Error(err) => {
                self.banner = Some((err, true));
            }
        }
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
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(msgs) = store.load_messages(jid, MESSAGE_LOAD_LIMIT)
        {
            self.messages_by_chat.insert(jid.to_string(), msgs);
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

        // Backdrop para fechar menus suspensos ao clicar fora (inclui menu ⋮ da mensagem)
        if self.sidebar_menu_open || self.chat_header_menu_open || self.open_message_menu.is_some() {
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

        if let Some(msg_id) = &self.open_message_menu {
            layers = layers.push(self.view_message_context_overlay(msg_id));
        }

        if let Some(modal) = &self.forward_modal {
            layers = layers.push(self.view_forward_modal(modal));
        }

        if let Some(modal) = &self.delete_modal {
            layers = layers.push(self.view_delete_modal(modal));
        }

        if let Some(lightbox) = &self.photo_lightbox {
            layers = layers.push(self.view_photo_lightbox(lightbox));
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
            let show_dm_check = !chat.is_group && chat.last_from_me && !chat.last_message.is_empty();
            let preview = if chat.last_message.is_empty() {
                "Sem mensagens ainda".to_string()
            } else if chat.is_group
                && let Some(sender) = chat
                    .last_sender_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            {
                truncate_chars(&format!("{sender}: {}", chat.last_message), 33)
            } else {
                truncate_chars(&chat.last_message, 32)
            };

            let mut top_row = row![
                text(truncate_chars(&chat.name, 28))
                    .size(14.5)
                    .color(TEXT_PRIMARY)
                    .wrapping(text::Wrapping::None)
                    .width(Length::Fill),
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
            bottom_row = bottom_row.push(
                text(preview)
                    .size(12.5)
                    .color(TEXT_MUTED)
                    .wrapping(text::Wrapping::None)
                    .width(Length::Fill),
            );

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
        let subtitle = chat_meta.and_then(chat_subtitle);

        let header_avatar = self.view_avatar(selected_jid, chat_title, is_group, 40.0, false);

        let header_text: Element<'_, Message> = if let Some(sub) = subtitle {
            column![
                text(chat_title)
                    .size(15.5)
                    .color(TEXT_PRIMARY)
                    .wrapping(text::Wrapping::None),
                text(sub)
                    .size(11.5)
                    .color(TEXT_MUTED)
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

            let composer_pill = container(
                row![
                    text_input("Digite uma mensagem", &self.draft)
                        .on_input(Message::DraftChanged)
                        .on_submit(Message::SendMessage)
                        .padding([9, 14])
                        .size(14)
                        .style(borderless_input_style)
                        .width(Length::Fill),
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
                    .style(|_, status| accent_circle_button_style(18.0, status)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([4, 6])
            .width(Length::Fill)
            .style(composer_pill_style);

            panel_col = panel_col.push(
                container(composer_pill)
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
            let qsender = msg.quoted_sender.as_deref().unwrap_or("Mensagem");
            let from_me = msg.from_me;
            let stripe_color = if from_me {
                ACCENT_BRIGHT
            } else {
                sender_name_color(qsender)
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
        if !time_str.is_empty() {
            meta_inline = meta_inline.push(
                text(time_str)
                    .size(10.5)
                    .wrapping(text::Wrapping::None)
                    .color(if msg.from_me {
                        Color::from_rgba(0.945, 0.949, 0.953, 0.62)
                    } else {
                        TEXT_MUTED
                    }),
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
        let bubble_max_width = if self.right_panel.is_some() {
            320.0
        } else {
            480.0
        };
        let bubble = container(bubble_inner)
            .padding([6, 10])
            .max_width(bubble_max_width)
            .style(move |_| bubble_style(from_me, is_first_in_group));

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
            items = items.push(menu_action_item(
                icons::COPY,
                "Copiar",
                TEXT_PRIMARY,
                Message::CopyText(msg.body.clone()),
            ));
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

        container(items).width(Length::Fixed(218.0)).style(menu_card_style).into()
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
        let menu = container(
            column![
                menu_action_item(icons::REFRESH, "Reconectar", TEXT_PRIMARY, Message::Reconnect),
                menu_action_item(icons::LOGOUT, "Sair da conta", DANGER, Message::Logout),
            ]
            .spacing(2)
            .padding(6),
        )
        .width(Length::Fixed(185.0))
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
        shared_col = shared_col.push(self.view_shared_items_tab(&data.shared, active_tab, now_date));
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
            tab_card = tab_card.push(self.view_shared_items_tab(&data.shared, tab, now_date));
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
        &self,
        shared: &'a SharedItemsBundle,
        tab: InfoTab,
        now_date: NaiveDate,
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
                for item in shared.media.iter().take(40) {
                    let subtitle = if item.caption.is_empty() {
                        format!(
                            "{} · {}",
                            item.sender_name,
                            format_chat_list_time(item.timestamp, now_date)
                        )
                    } else {
                        format!(
                            "{} · {} · {}",
                            truncate_chars(&item.caption, 28),
                            item.sender_name,
                            format_chat_list_time(item.timestamp, now_date)
                        )
                    };
                    list = list.push(
                        container(
                            row![
                                container(icons::icon(icons::IMAGE, 18.0, ACCENT_BRIGHT))
                                    .width(Length::Fixed(34.0))
                                    .height(Length::Fixed(34.0))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center)
                                    .style(|_| container::Style {
                                        background: Some(Background::Color(BG_CHIP_ACTIVE)),
                                        border: Border {
                                            radius: 8.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                                column![
                                    text(item.kind.label_pt()).size(12.5).color(TEXT_PRIMARY),
                                    text(subtitle).size(11).color(TEXT_MUTED),
                                ]
                                .spacing(1)
                                .width(Length::Fill),
                            ]
                            .spacing(10)
                            .align_y(Alignment::Center),
                        )
                        .padding([6, 8])
                        .width(Length::Fill)
                        .style(shared_item_row_style),
                    );
                }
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
                    let doc_title = if doc.caption.is_empty() {
                        ChatMediaKind::Document.label_pt().to_string()
                    } else {
                        truncate_chars(&doc.caption, 32)
                    };
                    list = list.push(
                        container(
                            row![
                                container(icons::icon(icons::DOCUMENT, 18.0, STATUS_WARN))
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
                                    text(doc_title).size(12.5).color(TEXT_PRIMARY),
                                    text(format!(
                                        "{} · {}",
                                        doc.sender_name,
                                        format_chat_list_time(doc.timestamp, now_date)
                                    ))
                                    .size(11)
                                    .color(TEXT_MUTED),
                                ]
                                .spacing(1)
                                .width(Length::Fill),
                            ]
                            .spacing(10)
                            .align_y(Alignment::Center),
                        )
                        .padding([6, 8])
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
