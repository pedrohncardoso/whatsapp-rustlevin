use std::path::Path;

use chrono::{Local, NaiveDate, TimeZone};
use iced::widget::{
    Space, Stack, button, column, container, image, mouse_area, row, scrollable, text, text_input,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length};

use crate::formatting;
use crate::icons;
use crate::models::{ChatMediaKind, format_chat_list_time, format_date_separator};

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::{App, CHANNEL_MEDIA_MAX_HEIGHT, CHANNEL_MEDIA_MAX_WIDTH};

impl App {
    pub(super) fn view_channels_sidebar(&self) -> Element<'_, Message> {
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

    pub(super) fn view_channels_main_panel(&self) -> Element<'_, Message> {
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

    pub(super) fn view_follow_channel_modal<'a>(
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

    pub(super) fn view_communities_sidebar(&self) -> Element<'_, Message> {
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

    pub(super) fn view_communities_main_panel(&self) -> Element<'_, Message> {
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

    pub(super) fn view_create_community_modal<'a>(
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

}
