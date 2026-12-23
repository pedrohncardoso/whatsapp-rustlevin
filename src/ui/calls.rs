use chrono::Local;
use iced::widget::{
    Space, button, column, container, row, scrollable, text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length};

use crate::icons;
use crate::models::{
    CallOutcome, Chat, format_chat_list_time, format_media_duration, format_receipt_timestamp,
};

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::App;

impl App {
    pub(super) fn view_calls_sidebar(&self) -> Element<'_, Message> {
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

    pub(super) fn view_calls_main_panel(&self) -> Element<'_, Message> {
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

    pub(super) fn view_new_call_modal<'a>(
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

    pub(super) fn view_incoming_call_banner<'a>(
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

}
