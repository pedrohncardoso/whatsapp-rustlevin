use iced::widget::{
    Space, Stack, button, column, container, image, mouse_area, row, scrollable, slider, text,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length};

use crate::icons;
use crate::models::{
    ChatMediaKind, ChatMessage, MediaDownloadState, MessageMediaInfo, MessageReceiptStatus,
    format_file_size, format_media_duration,
};

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::{App, AUDIO_WAVEFORM_BARS, MEDIA_MAX_HEIGHT, MEDIA_MAX_WIDTH, STICKER_SIZE};

impl App {
    pub(super) fn view_sticker_content<'a>(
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
            container(icons::icon(icons::STICKER, 42.0, self.palette().text_muted))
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

    pub(super) fn view_visual_media_content<'a>(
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
            container(icons::icon(icon_bytes, 38.0, self.palette().text_subtle))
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
                .color(self.palette().text_primary)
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

    pub(super) fn view_media_state_overlay<'a>(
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

    pub(super) fn view_audio_content<'a>(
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
            MediaDownloadState::Downloading => container(icons::icon(icons::CLOCK, 18.0, self.palette().text_muted))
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

        let mic_dot_color = if msg.status == MessageReceiptStatus::Played
            || self.played_audio_ids.contains(&msg.id)
        {
            RECEIPT_BLUE
        } else {
            ACCENT_BRIGHT
        };
        let avatar_inner: Element<'a, Message> = if msg.from_me {
            self.view_own_avatar_circle(38.0)
        } else {
            self.view_avatar(&msg.sender, &msg.sender_name, false, 38.0, true)
        };
        let avatar_with_mic = Stack::new()
            .width(Length::Fixed(40.0))
            .height(Length::Fixed(40.0))
            .push(avatar_inner)
            .push(
                container(
                    container(icons::icon(icons::MIC, 9.0, Color::WHITE))
                        .width(Length::Fixed(16.0))
                        .height(Length::Fixed(16.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| container::Style {
                            background: Some(Background::Color(mic_dot_color)),
                            border: Border {
                                color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                                width: 1.0,
                                radius: 8.0.into(),
                            },
                            ..Default::default()
                        }),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(Alignment::End),
            );

        let mut top_row = row![avatar_with_mic, lead_btn, waveform_row]
            .spacing(6)
            .align_y(Alignment::Center);

        if is_ready {
            let speed_label = format_audio_speed_label(speed);
            let mut speed_btn = button(
                text(speed_label)
                    .size(10.5)
                    .color(if is_active {
                        Color::WHITE
                    } else {
                        self.palette().text_muted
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
                .color(self.palette().text_muted)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        if let Some(hint) = state_hint {
            bottom_row = bottom_row.push(
                text(hint)
                    .size(10.0)
                    .color(self.palette().text_subtle)
                    .wrapping(text::Wrapping::None),
            );
        }
        bottom_row = bottom_row.push(Space::new().width(Length::Fill));
        bottom_row = bottom_row.push(meta_inline);

        column![top_row, bottom_row]
            .spacing(4)
            .width(Length::Fixed(292.0))
            .into()
    }

    pub(super) fn view_document_content<'a>(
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
                        .color(self.palette().text_primary),
                    text(sub_parts.join(" · "))
                        .size(11.0)
                        .color(self.palette().text_muted)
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
                self.palette().bg_quote_out
            } else {
                self.palette().bg_quote_in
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
                                    icons::icon(icons::SAVE, 13.0, self.palette().text_primary),
                                    text("Salvar como").size(11.5).color(self.palette().text_primary),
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
                        .color(self.palette().text_muted),
                );
            }
            MediaDownloadState::NeedsPhoneSync => {
                actions = actions.push(
                    button(
                        row![
                            icons::icon(icons::HISTORY, 13.0, self.palette().text_primary),
                            text("Carregar do celular").size(11.5).color(self.palette().text_primary),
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
                            icons::icon(icons::RETRY, 13.0, self.palette().text_primary),
                            text("Tentar novamente").size(11.5).color(self.palette().text_primary),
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
            col = col.push(text(cap).size(13.0).color(self.palette().text_primary));
        }

        col = col.push(
            row![actions, Space::new().width(Length::Fill), meta_inline]
                .spacing(8)
                .align_y(Alignment::Center)
                .width(Length::Fill),
        );

        col.into()
    }

    pub(super) fn view_photo_lightbox<'a>(&'a self, lb: &'a PhotoLightboxState) -> Element<'a, Message> {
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

    pub(super) fn view_media_lightbox<'a>(&'a self, lb: &'a MediaLightboxState) -> Element<'a, Message> {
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

        let gallery_count = lb.gallery.len();
        let zoom_label = format!("{:.1}x", lb.zoom);
        let mut top_bar = row![
            text(truncate_chars(&lb.file_name, 42))
                .size(14.5)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .padding([14, 24]);

        if gallery_count > 1 {
            top_bar = top_bar.push(
                container(
                    text(format!("{} / {}", lb.gallery_idx + 1, gallery_count))
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                )
                .padding([5, 10])
                .style(media_badge_pill_style),
            );
        }

        if lb.zoom > 1.05 {
            top_bar = top_bar.push(
                button(icons::icon(icons::ZOOM_OUT, 16.0, TEXT_PRIMARY))
                    .on_press(Message::LightboxZoomOut)
                    .padding([7, 10])
                    .style(secondary_pill_button_style),
            );
        }

        top_bar = top_bar
            .push(
                button(
                    row![
                        icons::icon(icons::ZOOM_IN, 15.0, TEXT_PRIMARY),
                        text(zoom_label).size(12.5).color(TEXT_PRIMARY),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::LightboxToggleZoom)
                .padding([7, 12])
                .style(secondary_pill_button_style),
            )
            .push(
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
            )
            .push(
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
            );

        let img_center: Element<'a, Message> = if lb.zoom > 1.05 {
            let scaled_w = 900.0 * lb.zoom;
            let scaled_h = 620.0 * lb.zoom;
            scrollable(
                container(
                    mouse_area(
                        image(lb.handle.clone())
                            .width(Length::Fixed(scaled_w))
                            .height(Length::Fixed(scaled_h))
                            .content_fit(ContentFit::Contain),
                    )
                    .on_press(Message::LightboxToggleZoom),
                )
                .padding(16)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .direction(scrollable::Direction::Both {
                vertical: scrollable::Scrollbar::new().width(6).scroller_width(6),
                horizontal: scrollable::Scrollbar::new().width(6).scroller_width(6),
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            mouse_area(
                image(lb.handle.clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Contain),
            )
            .on_press(Message::LightboxToggleZoom)
            .into()
        };

        let center_body: Element<'a, Message> = if gallery_count > 1 {
            row![
                button(
                    container(icons::icon(icons::CHEVRON_LEFT, 26.0, Color::WHITE))
                        .width(Length::Fixed(46.0))
                        .height(Length::Fixed(46.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(media_circle_overlay_style),
                )
                .on_press(Message::LightboxPrev)
                .padding(0)
                .style(icon_ghost_button_style),
                container(img_center)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                button(
                    container(icons::icon(icons::CHEVRON_RIGHT, 26.0, Color::WHITE))
                        .width(Length::Fixed(46.0))
                        .height(Length::Fixed(46.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(media_circle_overlay_style),
                )
                .on_press(Message::LightboxNext)
                .padding(0)
                .style(icon_ghost_button_style),
            ]
            .spacing(12)
            .padding([0, 18])
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            container(img_center)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([8, 36])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        };

        let mut fg = column![top_bar, center_body]
            .width(Length::Fill)
            .height(Length::Fill);

        if let Some(ref cap) = lb.caption
            && !cap.trim().is_empty()
        {
            fg = fg.push(
                container(text(cap.as_str()).size(13.5).color(TEXT_PRIMARY))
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

    pub(super) fn view_video_modal<'a>(&'a self, modal: &'a VideoModalState) -> Element<'a, Message> {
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

}
