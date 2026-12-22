use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{Local, TimeZone};
use iced::futures::SinkExt;
use iced::widget::{
    button, column, container, qr_code, row, scrollable, text, text_input, Space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Subscription, Task, Theme};
use tokio::sync::mpsc;

use crate::models::{Chat, ChatMessage, ConnectionStatus, WaCommand, WaEvent, display_name_from_jid};
use crate::storage::AppStorage;
use crate::wa;

const MESSAGES_DB_PATH: &str = "zap_messages.db";
const MESSAGE_LOAD_LIMIT: usize = 200;

// Paleta escura inspirada no WhatsApp Desktop
const BG_APP: Color = Color::from_rgb(0.043, 0.078, 0.102); // #0b141a
const BG_SIDEBAR: Color = Color::from_rgb(0.067, 0.106, 0.129); // #111b21
const BG_HEADER: Color = Color::from_rgb(0.125, 0.173, 0.200); // #202c33
const BG_CHAT_ACTIVE: Color = Color::from_rgb(0.165, 0.224, 0.259); // #2a3942
const BG_BUBBLE_OUT: Color = Color::from_rgb(0.000, 0.361, 0.294); // #005c4b
const BG_BUBBLE_IN: Color = Color::from_rgb(0.125, 0.173, 0.200); // #202c33
const BG_ERROR: Color = Color::from_rgb(0.450, 0.145, 0.145);
const ACCENT: Color = Color::from_rgb(0.000, 0.659, 0.518); // #00a884
const ACCENT_HOVER: Color = Color::from_rgb(0.024, 0.745, 0.588);
const TEXT_PRIMARY: Color = Color::from_rgb(0.914, 0.929, 0.937); // #e9edef
const TEXT_MUTED: Color = Color::from_rgb(0.525, 0.588, 0.627); // #8696a0
const BORDER_SUBTLE: Color = Color::from_rgb(0.133, 0.180, 0.208); // #222e35
const STATUS_WARN: Color = Color::from_rgb(0.925, 0.706, 0.235);
const STATUS_ERR: Color = Color::from_rgb(0.910, 0.353, 0.353);

static EVENT_RX: Mutex<Option<mpsc::UnboundedReceiver<WaEvent>>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub enum Message {
    Wa(WaEvent),
    SelectChat(String),
    DraftChanged(String),
    SendMessage,
    SearchChanged(String),
    ToggleNewChat,
    NewChatPhoneChanged(String),
    SubmitNewChat,
    Reconnect,
    Logout,
    DismissError,
}

pub struct App {
    status: ConnectionStatus,
    qr_data: Option<qr_code::Data>,
    chats: Vec<Chat>,
    messages_by_chat: HashMap<String, Vec<ChatMessage>>,
    selected_chat: Option<String>,
    draft: String,
    search: String,
    show_new_chat: bool,
    new_chat_phone: String,
    error_banner: Option<String>,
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
            .and_then(|s| s.load_chats().ok())
            .unwrap_or_default();

        let (cmd_tx, evt_rx) = wa::spawn_worker();
        if let Ok(mut slot) = EVENT_RX.lock() {
            *slot = Some(evt_rx);
        }

        let app = Self {
            status: ConnectionStatus::Connecting,
            qr_data: None,
            chats: initial_chats,
            messages_by_chat: HashMap::new(),
            selected_chat: None,
            draft: String::new(),
            search: String::new(),
            show_new_chat: false,
            new_chat_phone: String::new(),
            error_banner: None,
            cmd_tx,
            storage,
        };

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
                self.error_banner = None;
            }
            Message::DraftChanged(value) => {
                self.draft = value;
            }
            Message::SendMessage => {
                let text = self.draft.trim().to_string();
                if let Some(chat_jid) = self.selected_chat.clone()
                    && !text.is_empty()
                {
                    let _ = self.cmd_tx.send(WaCommand::SendText { chat_jid, text });
                    self.draft.clear();
                }
            }
            Message::SearchChanged(value) => {
                self.search = value;
            }
            Message::ToggleNewChat => {
                self.show_new_chat = !self.show_new_chat;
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
            Message::Reconnect => {
                self.error_banner = None;
                self.qr_data = None;
                let _ = self.cmd_tx.send(WaCommand::Reconnect);
            }
            Message::Logout => {
                self.error_banner = None;
                self.qr_data = None;
                self.chats.clear();
                self.messages_by_chat.clear();
                self.selected_chat = None;
                let _ = self.cmd_tx.send(WaCommand::Logout);
            }
            Message::DismissError => {
                self.error_banner = None;
            }
        }
        Task::none()
    }

    fn handle_wa_event(&mut self, event: WaEvent) {
        match event {
            WaEvent::StatusChanged(status) => {
                if matches!(status, ConnectionStatus::Connected) {
                    self.qr_data = None;
                    self.error_banner = None;
                }
                self.status = status;
            }
            WaEvent::QrCode(code) => match qr_code::Data::new(&code) {
                Ok(data) => {
                    self.qr_data = Some(data);
                    self.status = ConnectionStatus::AwaitingQr;
                }
                Err(e) => {
                    self.error_banner = Some(format!("Falha ao gerar QR Code: {e}"));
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

                self.push_message(message);
                self.upsert_chat_in_memory(
                    &chat_jid,
                    chat_name.as_deref(),
                    &preview,
                    ts,
                    !from_me && !is_selected,
                    is_group,
                );

                if is_selected && !from_me
                    && let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                {
                    let _ = store.mark_chat_read(&chat_jid);
                }
            }
            WaEvent::MessageSent(message) => {
                let chat_jid = message.chat_jid.clone();
                let preview = message.body.clone();
                let ts = message.timestamp;
                let is_group = chat_jid.ends_with("@g.us");

                self.push_message(message);
                self.upsert_chat_in_memory(&chat_jid, None, &preview, ts, false, is_group);
                self.error_banner = None;
            }
            WaEvent::HistorySynced => {
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(chats) = store.load_chats()
                {
                    self.chats = chats;
                }
                if let Some(selected) = self.selected_chat.clone() {
                    self.load_messages_for(&selected);
                }
            }
            WaEvent::ChatOpened(chat) => {
                let jid = chat.jid.clone();
                if !self.chats.iter().any(|c| c.jid == jid) {
                    self.chats.insert(0, chat);
                    self.chats.sort_by(|a, b| b.last_timestamp.cmp(&a.last_timestamp));
                }
                self.selected_chat = Some(jid.clone());
                self.load_messages_for(&jid);
                self.error_banner = None;
            }
            WaEvent::Error(err) => {
                self.error_banner = Some(err);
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

    fn upsert_chat_in_memory(
        &mut self,
        jid: &str,
        name: Option<&str>,
        last_message: &str,
        timestamp: i64,
        increment_unread: bool,
        is_group: bool,
    ) {
        if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
            if let Some(new_name) = name.filter(|n| !n.trim().is_empty()) {
                chat.name = new_name.to_string();
            }
            if timestamp >= chat.last_timestamp {
                chat.last_timestamp = timestamp;
                chat.last_message = last_message.to_string();
            }
            if increment_unread {
                chat.unread_count += 1;
            }
            chat.is_group |= is_group;
        } else {
            self.chats.push(Chat {
                jid: jid.to_string(),
                name: name
                    .filter(|n| !n.trim().is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| display_name_from_jid(jid)),
                last_message: last_message.to_string(),
                last_timestamp: timestamp,
                unread_count: if increment_unread { 1 } else { 0 },
                is_group,
            });
        }

        self.chats.sort_by(|a, b| {
            b.last_timestamp
                .cmp(&a.last_timestamp)
                .then_with(|| a.name.cmp(&b.name))
        });
    }

    pub fn view(&self) -> Element<'_, Message> {
        let body = if self.should_show_pairing_screen() {
            self.view_pairing()
        } else {
            self.view_main_layout()
        };

        let mut root = column![];
        if let Some(err) = &self.error_banner {
            let banner = container(
                row![
                    text(err).size(13).color(TEXT_PRIMARY).width(Length::Fill),
                    button(text("Fechar").size(12).color(TEXT_PRIMARY))
                        .on_press(Message::DismissError)
                        .style(ghost_button_style)
                        .padding([4, 10]),
                ]
                .align_y(Alignment::Center)
                .spacing(12),
            )
            .width(Length::Fill)
            .padding([8, 16])
            .style(error_banner_style);
            root = root.push(banner);
        }

        root = root.push(body);

        container(root)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(app_bg_style)
            .into()
    }

    fn should_show_pairing_screen(&self) -> bool {
        matches!(self.status, ConnectionStatus::AwaitingQr)
            || (matches!(self.status, ConnectionStatus::LoggedOut) && self.chats.is_empty())
            || (matches!(self.status, ConnectionStatus::Connecting) && self.chats.is_empty())
    }

    fn view_pairing(&self) -> Element<'_, Message> {
        let header = column![
            text("WhatsApp Rustlevin")
                .size(28)
                .color(TEXT_PRIMARY),
            text("Cliente desktop nativo em Rust (sem Electron)")
                .size(14)
                .color(TEXT_MUTED),
        ]
        .spacing(4)
        .align_x(Alignment::Center);

        let qr_content: Element<'_, Message> = if let Some(data) = &self.qr_data {
            container(
                qr_code(data)
                    .cell_size(5.0)
                    .style(qr_style),
            )
            .padding(16)
            .style(white_card_style)
            .into()
        } else if matches!(self.status, ConnectionStatus::LoggedOut) {
            column![
                text("Sessão encerrada.")
                    .size(16)
                    .color(TEXT_PRIMARY),
                button(text("Gerar novo QR Code").size(14).color(BG_APP))
                    .on_press(Message::Reconnect)
                    .padding([10, 20])
                    .style(accent_button_style),
            ]
            .spacing(16)
            .align_x(Alignment::Center)
            .into()
        } else {
            container(
                text("Aguardando QR Code do WhatsApp...")
                    .size(15)
                    .color(TEXT_MUTED),
            )
            .padding(48)
            .into()
        };

        let instructions = column![
            text("Como conectar:").size(14).color(ACCENT),
            text("1. Abra o WhatsApp no seu celular").size(13).color(TEXT_PRIMARY),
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
                .spacing(24)
                .align_x(Alignment::Center),
        )
        .padding(36)
        .style(card_style);

        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into()
    }

    fn view_main_layout(&self) -> Element<'_, Message> {
        row![self.view_sidebar(), self.view_chat_panel()]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_sidebar(&self) -> Element<'_, Message> {
        let (status_label, status_color) = match &self.status {
            ConnectionStatus::Connected => ("Online", ACCENT),
            ConnectionStatus::Connecting => ("Conectando...", STATUS_WARN),
            ConnectionStatus::AwaitingQr => ("Aguardando QR", STATUS_WARN),
            ConnectionStatus::Disconnected(_) => ("Desconectado", STATUS_ERR),
            ConnectionStatus::LoggedOut => ("Deslogado", STATUS_ERR),
        };

        let header = container(
            row![
                column![
                    text("ZapRust").size(18).color(TEXT_PRIMARY),
                    text(status_label).size(11).color(status_color),
                ]
                .spacing(1)
                .width(Length::Fill),
                button(text("+ Nova").size(12).color(BG_APP))
                    .on_press(Message::ToggleNewChat)
                    .padding([6, 10])
                    .style(accent_button_style),
                button(text("Sair").size(12).color(TEXT_MUTED))
                    .on_press(Message::Logout)
                    .padding([6, 8])
                    .style(ghost_button_style),
            ]
            .align_y(Alignment::Center)
            .spacing(6),
        )
        .width(Length::Fill)
        .padding([12, 14])
        .style(header_style);

        let mut sidebar_col = column![header];

        if self.show_new_chat {
            let new_chat_box = container(
                row![
                    text_input("5511999999999", &self.new_chat_phone)
                        .on_input(Message::NewChatPhoneChanged)
                        .on_submit(Message::SubmitNewChat)
                        .padding(8)
                        .size(13)
                        .style(input_style)
                        .width(Length::Fill),
                    button(text("Abrir").size(12).color(BG_APP))
                        .on_press(Message::SubmitNewChat)
                        .padding([8, 12])
                        .style(accent_button_style),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .style(sidebar_style);
            sidebar_col = sidebar_col.push(new_chat_box);
        }

        let search_box = container(
            text_input("Pesquisar conversas...", &self.search)
                .on_input(Message::SearchChanged)
                .padding([8, 12])
                .size(13)
                .style(input_style)
                .width(Length::Fill),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .style(sidebar_style);

        sidebar_col = sidebar_col.push(search_box);

        let needle = self.search.trim().to_lowercase();
        let mut chat_list = column![].spacing(1).width(Length::Fill);
        let mut visible_count = 0;

        for chat in &self.chats {
            if !needle.is_empty()
                && !chat.name.to_lowercase().contains(&needle)
                && !chat.jid.to_lowercase().contains(&needle)
                && !chat.last_message.to_lowercase().contains(&needle)
            {
                continue;
            }
            visible_count += 1;

            let is_selected = self.selected_chat.as_deref() == Some(chat.jid.as_str());
            let time_str = format_timestamp(chat.last_timestamp);
            let preview = if chat.last_message.is_empty() {
                "Sem mensagens ainda".to_string()
            } else {
                truncate_chars(&chat.last_message, 38)
            };

            let mut top_row = row![
                text(&chat.name)
                    .size(14)
                    .color(TEXT_PRIMARY)
                    .width(Length::Fill),
            ]
            .align_y(Alignment::Center)
            .spacing(6);

            if !time_str.is_empty() {
                top_row = top_row.push(text(time_str).size(11).color(if chat.unread_count > 0 {
                    ACCENT
                } else {
                    TEXT_MUTED
                }));
            }

            let mut bottom_row = row![
                text(preview)
                    .size(12)
                    .color(TEXT_MUTED)
                    .width(Length::Fill),
            ]
            .align_y(Alignment::Center)
            .spacing(6);

            if chat.unread_count > 0 {
                let badge = container(
                    text(chat.unread_count.to_string())
                        .size(11)
                        .color(BG_APP),
                )
                .padding([2, 6])
                .style(unread_badge_style);
                bottom_row = bottom_row.push(badge);
            }

            let item_content = column![top_row, bottom_row].spacing(3).width(Length::Fill);

            let btn = button(item_content)
                .on_press(Message::SelectChat(chat.jid.clone()))
                .padding([10, 14])
                .width(Length::Fill)
                .style(move |_theme, status| chat_item_style(is_selected, status));

            chat_list = chat_list.push(btn);
        }

        if visible_count == 0 {
            let empty_msg = if self.chats.is_empty() {
                "Nenhuma conversa ainda.\nClique em '+ Nova' para começar."
            } else {
                "Nenhuma conversa encontrada."
            };
            chat_list = chat_list.push(
                container(text(empty_msg).size(13).color(TEXT_MUTED))
                    .padding(24)
                    .width(Length::Fill)
                    .center_x(Length::Fill),
            );
        }

        sidebar_col = sidebar_col.push(
            scrollable(chat_list)
                .height(Length::Fill)
                .width(Length::Fill),
        );

        container(sidebar_col)
            .width(Length::Fixed(320.0))
            .height(Length::Fill)
            .style(sidebar_style)
            .into()
    }

    fn view_chat_panel(&self) -> Element<'_, Message> {
        let Some(selected_jid) = &self.selected_chat else {
            return container(
                column![
                    text("WhatsApp Rustlevin").size(24).color(TEXT_PRIMARY),
                    text("Selecione uma conversa à esquerda ou clique em '+ Nova'.")
                        .size(14)
                        .color(TEXT_MUTED),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(app_bg_style)
            .into();
        };

        let chat_meta = self.chats.iter().find(|c| &c.jid == selected_jid);
        let chat_title = chat_meta
            .map(|c| c.name.as_str())
            .unwrap_or(selected_jid.as_str());
        let is_group = chat_meta.map(|c| c.is_group).unwrap_or(false);

        let chat_header = container(
            column![
                text(chat_title).size(16).color(TEXT_PRIMARY),
                text(selected_jid).size(11).color(TEXT_MUTED),
            ]
            .spacing(1),
        )
        .width(Length::Fill)
        .padding([12, 18])
        .style(header_style);

        let messages = self
            .messages_by_chat
            .get(selected_jid)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let mut msg_col = column![].spacing(8).padding([16, 20]).width(Length::Fill);

        if messages.is_empty() {
            msg_col = msg_col.push(
                container(
                    text("Nenhuma mensagem nesta conversa ainda.")
                        .size(13)
                        .color(TEXT_MUTED),
                )
                .padding(24)
                .center_x(Length::Fill)
                .width(Length::Fill),
            );
        } else {
            for msg in messages {
                let time_str = format_timestamp(msg.timestamp);
                let mut bubble_inner = column![].spacing(2);

                if is_group && !msg.from_me {
                    bubble_inner =
                        bubble_inner.push(text(&msg.sender_name).size(11).color(ACCENT));
                }

                bubble_inner = bubble_inner.push(
                    text(&msg.body)
                        .size(14)
                        .color(TEXT_PRIMARY),
                );

                if !time_str.is_empty() {
                    bubble_inner = bubble_inner.push(
                        row![
                            Space::new().width(Length::Fill),
                            text(time_str).size(10).color(TEXT_MUTED),
                        ]
                        .width(Length::Shrink),
                    );
                }

                let bubble = container(bubble_inner)
                    .padding([8, 12])
                    .max_width(520.0)
                    .style(if msg.from_me {
                        bubble_out_style
                    } else {
                        bubble_in_style
                    });

                let aligned = if msg.from_me {
                    row![Space::new().width(Length::Fill), bubble].width(Length::Fill)
                } else {
                    row![bubble, Space::new().width(Length::Fill)].width(Length::Fill)
                };

                msg_col = msg_col.push(aligned);
            }
        }

        let scroll_area = scrollable(msg_col)
            .anchor_bottom()
            .height(Length::Fill)
            .width(Length::Fill);

        let composer = container(
            row![
                text_input("Digite uma mensagem...", &self.draft)
                    .on_input(Message::DraftChanged)
                    .on_submit(Message::SendMessage)
                    .padding([10, 14])
                    .size(14)
                    .style(input_style)
                    .width(Length::Fill),
                button(text("Enviar").size(14).color(BG_APP))
                    .on_press(Message::SendMessage)
                    .padding([10, 20])
                    .style(accent_button_style),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([10, 16])
        .style(header_style);

        column![chat_header, scroll_area, composer]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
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

fn format_timestamp(ts: i64) -> String {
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

// --- Estilos ---

fn app_bg_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_APP)),
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn sidebar_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SIDEBAR)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

fn header_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_HEADER)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

fn card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SIDEBAR)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 16.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.4),
            offset: iced::Vector::new(0.0, 8.0),
            blur_radius: 24.0,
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

fn bubble_out_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_BUBBLE_OUT)),
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn bubble_in_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_BUBBLE_IN)),
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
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

fn error_banner_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_ERROR)),
        ..Default::default()
    }
}

fn accent_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => ACCENT_HOVER,
        _ => ACCENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: BG_APP,
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn ghost_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(BG_CHAT_ACTIVE)),
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: TEXT_MUTED,
        border: Border {
            radius: 8.0.into(),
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
            button::Status::Hovered | button::Status::Pressed => BG_HEADER,
            _ => BG_SIDEBAR,
        }
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border::default(),
        ..Default::default()
    }
}

fn input_style(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT,
        _ => BORDER_SUBTLE,
    };
    text_input::Style {
        background: Background::Color(BG_APP),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 8.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: ACCENT,
    }
}
