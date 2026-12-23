use chrono::Local;
use iced::widget::{
    Space, Stack, button, column, container, image, mouse_area, row, scrollable, text, text_input,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length};

use crate::icons;
use crate::models::{
    ConnectionStatus, avatar_initials, format_chat_list_time, split_preview_media_prefix,
};

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::App;

impl App {
    pub(super) fn rail_icon_button<'a>(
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

    pub(super) fn view_own_avatar_circle(&self, size: f32) -> Element<'_, Message> {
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

    pub(super) fn view_rail(&self) -> Element<'_, Message> {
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

    pub(super) fn view_sidebar(&self) -> Element<'_, Message> {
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

            let draft_preview = chat
                .draft
                .as_deref()
                .map(collapse_preview_whitespace)
                .filter(|d| !d.is_empty());
            let mut bottom_row = row![].align_y(Alignment::Center).spacing(4);
            if draft_preview.is_none() && show_dm_check {
                bottom_row =
                    bottom_row.push(receipt_tick_icon(chat.last_message_status, 14.0, pal.text_muted));
            }
            if let Some(d_text) = draft_preview {
                bottom_row = bottom_row.push(
                    container(
                        row![
                            text("Rascunho: ")
                                .size(12.5)
                                .color(ACCENT_BRIGHT)
                                .wrapping(text::Wrapping::None),
                            text(truncate_chars(&d_text, 26))
                                .size(12.5)
                                .color(pal.text_muted)
                                .wrapping(text::Wrapping::None),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .clip(true),
                );
            } else if let Some(activity_text) = active_chat_state {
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

    pub(super) fn view_filter_chip(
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

    pub(super) fn view_avatar(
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

    pub(super) fn view_extra_avatar(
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

    pub(super) fn view_sidebar_dropdown(&self) -> Element<'_, Message> {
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

    pub(super) fn view_chat_context_dropdown(&self, ctx: &ChatContextMenuState) -> Element<'_, Message> {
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

}
