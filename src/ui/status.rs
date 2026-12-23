use chrono::{Local, NaiveDate};
use iced::widget::{
    Space, Stack, button, column, container, image, mouse_area, row, scrollable, text, text_input,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length};

use crate::icons;
use crate::models::{
    StatusContactGroup, StatusItem, StatusMediaKind, format_chat_list_time,
    format_receipt_timestamp,
};

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::{App, STATUS_QUICK_REACTIONS, STATUS_REPLY_ID};

impl App {
    pub(super) fn view_status_sidebar(&self) -> Element<'_, Message> {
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

    pub(super) fn view_status_contact_row<'a>(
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

    pub(super) fn view_status_main_panel(&self) -> Element<'_, Message> {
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

    pub(super) fn view_status_viewer<'a>(&'a self, viewer: &'a StatusViewerState) -> Element<'a, Message> {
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

    pub(super) fn view_status_item_content<'a>(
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

    pub(super) fn view_status_composer_modal<'a>(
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

}
