use iced::widget::{
    Space, Stack, button, checkbox, column, container, image, mouse_area, row, scrollable, text,
    text_input,
};
use iced::{Alignment, Background, Color, ContentFit, Element, Length};

use crate::icons;
use crate::models::{chat_subtitle, format_file_size};

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::App;

impl App {
    pub(super) fn view_forward_modal<'a>(&'a self, modal: &'a ForwardModalState) -> Element<'a, Message> {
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

    pub(super) fn view_delete_modal<'a>(&'a self, modal: &'a DeleteModalState) -> Element<'a, Message> {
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

    pub(super) fn view_send_preview_modal<'a>(&'a self, preview: &'a SendPreviewState) -> Element<'a, Message> {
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

    pub(super) fn view_create_poll_modal<'a>(&'a self, modal: &'a CreatePollModalState) -> Element<'a, Message> {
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

    pub(super) fn view_chat_confirm_modal<'a>(&'a self, action: &'a ChatConfirmAction) -> Element<'a, Message> {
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

    pub(super) fn view_leave_group_confirm_modal<'a>(&'a self, group_jid: &'a str) -> Element<'a, Message> {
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

}
