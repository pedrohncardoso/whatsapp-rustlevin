use std::time::Instant;

use chrono::{Local, NaiveDate, TimeZone, Utc};
use iced::font::{self, Font};
use iced::keyboard::{self, key::Named};
use iced::widget::{
    Space, Stack, button, column, container, image, mouse_area, rich_text, row,
    scrollable, span, text, text_editor, text_input,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Shadow, Vector};

use crate::audio::VoiceRecorder;
use crate::formatting::{self, TextSegment};
use crate::icons;
use crate::models::{
    Chat, ChatMediaKind, ChatMessage, ChatPresenceStatus, ContactCardData, LinkPreviewData,
    LocationData, PollMessageData, avatar_initials, chat_subtitle, format_date_separator,
    format_disappearing_label, format_last_seen_pt, format_media_duration,
};
use crate::sticker_tray;

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::{App, QUICK_REACTIONS, RIGHT_PANEL_WIDTH};

impl App {
    pub(super) fn view_chat_panel(&self) -> Element<'_, Message> {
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
        let ephemeral_secs = chat_meta.map(|c| c.ephemeral_expiration).unwrap_or(0);
        let mut title_row = row![
            text(chat_title)
                .size(15.5)
                .color(self.palette().text_primary)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if ephemeral_secs > 0 {
            let short_label = match ephemeral_secs {
                86_400 => "24h",
                604_800 => "7d",
                7_776_000 => "90d",
                other => format_disappearing_label(other),
            };
            title_row = title_row.push(
                container(
                    row![
                        icons::icon(icons::CLOCK, 11.0, ACCENT_BRIGHT),
                        text(short_label).size(10.5).color(ACCENT_BRIGHT),
                    ]
                    .spacing(3)
                    .align_y(Alignment::Center),
                )
                .padding([2, 6])
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.66, 0.52, 0.14))),
                    border: Border {
                        color: WA_GREEN,
                        width: 0.8,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
            );
        }

        let header_text: Element<'_, Message> = if let Some((sub, is_green)) = subtitle_info {
            column![
                title_row,
                text(sub)
                    .size(11.5)
                    .color(if is_green { ACCENT_BRIGHT } else { self.palette().text_muted })
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(1)
            .width(Length::Fill)
            .into()
        } else {
            container(title_row).width(Length::Fill).into()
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

    pub(super) fn view_message_item<'a>(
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

    pub(super) fn view_message_context_overlay<'a>(&'a self, msg_id: &'a str) -> Element<'a, Message> {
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

    pub(super) fn view_inline_message_menu<'a>(&self, msg: &'a ChatMessage) -> Element<'a, Message> {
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

    pub(super) fn view_selection_bar(&self) -> Element<'_, Message> {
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

    pub(super) fn view_chat_header_dropdown(&self) -> Element<'_, Message> {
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
        if let Some(selected_jid) = &self.selected_chat {
            let is_group = self
                .chats
                .iter()
                .find(|c| &c.jid == selected_jid)
                .map(|c| c.is_group)
                .unwrap_or(false);
            let eph_msg = if is_group {
                Message::OpenGroupInfo(selected_jid.clone())
            } else {
                Message::OpenContactProfile {
                    jid: selected_jid.clone(),
                    common_gid: None,
                }
            };
            items = items.push(menu_action_item(
                icons::CLOCK,
                "Mensagens temporárias",
                self.palette().text_primary,
                eph_msg,
            ));
            items = items.push(menu_action_item(
                icons::DOWNLOAD,
                "Exportar conversa (.txt)",
                self.palette().text_primary,
                Message::ExportChat {
                    chat_jid: selected_jid.clone(),
                    with_media: false,
                },
            ));
            items = items.push(menu_action_item(
                icons::ARCHIVE,
                "Exportar com mídias (.zip)",
                self.palette().text_primary,
                Message::ExportChat {
                    chat_jid: selected_jid.clone(),
                    with_media: true,
                },
            ));
        }
        items = items.push(menu_action_item(
            icons::CLOSE,
            "Fechar conversa",
            self.palette().text_primary,
            Message::CloseChat,
        ));
        let menu = container(items)
            .width(Length::Fixed(240.0))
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

    pub(super) fn active_activity_label(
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

    pub(super) fn header_subtitle_info(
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

    pub(super) fn view_recording_bar(&self, rec: &VoiceRecorder) -> Element<'_, Message> {
        let elapsed = rec.elapsed_secs();
        let dot_bright = ((elapsed * 2.0) as u64).is_multiple_of(2);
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

    pub(super) fn view_quick_reaction_bar<'a>(&self, msg: &'a ChatMessage) -> Element<'a, Message> {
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

    pub(super) fn view_reaction_pills<'a>(&self, msg: &'a ChatMessage) -> Element<'a, Message> {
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

    pub(super) fn view_static_wallpaper(&self) -> Element<'_, Message> {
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

    pub(super) fn view_formatted_message_text<'a>(&'a self, body: &str) -> Element<'a, Message> {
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

    pub(super) fn view_link_preview_card<'a>(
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

    pub(super) fn view_picker_tray(&self) -> Element<'_, Message> {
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

    pub(super) fn view_photo_album_item<'a>(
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

    pub(super) fn view_poll_card<'a>(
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

    pub(super) fn view_contact_card<'a>(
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

    pub(super) fn view_location_card<'a>(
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

    pub(super) fn view_drag_drop_overlay(&self) -> Element<'_, Message> {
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

    pub(super) fn view_attach_dropdown(&self) -> Element<'_, Message> {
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

}
