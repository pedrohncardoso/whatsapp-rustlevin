use chrono::{Local, NaiveDate};
use iced::widget::{
    Space, Stack, button, column, container, image, mouse_area, row, scrollable, text, text_input,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length};

use crate::icons;
use crate::models::{
    ChatMediaKind, ChatMessage, ConnectionStatus, ContactProfileData, GroupInfoData,
    GroupMemberAction, MessageReceiptEntry, SharedItemsBundle, format_chat_list_time,
    format_disappearing_label, format_file_size, format_media_duration, format_receipt_timestamp,
};

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::{App, MEDIA_GRID_CELL, RIGHT_PANEL_WIDTH};

impl App {
    pub(super) fn view_chat_privacy_and_export_card(
        &self,
        chat_jid: &str,
    ) -> Element<'_, Message> {
        let pal = self.palette();
        let current_secs = self
            .chats
            .iter()
            .find(|c| c.jid == chat_jid)
            .map(|c| c.ephemeral_expiration)
            .unwrap_or(0);
        let jid_owned = chat_jid.to_string();

        let timer_chip = |label: &'static str, secs: u32| {
            let active = current_secs == secs;
            button(
                text(label)
                    .size(11.5)
                    .color(if active { ACCENT_BRIGHT } else { pal.text_primary }),
            )
            .on_press(Message::SetDisappearingTimer {
                chat_jid: jid_owned.clone(),
                duration_secs: secs,
            })
            .padding([5, 9])
            .style(move |theme, status| chip_style(theme, active, status))
        };

        container(
            column![
                row![
                    icons::icon(icons::CLOCK, 14.0, WA_GREEN),
                    text("Mensagens temporárias").size(12.5).color(pal.text_primary),
                    Space::new().width(Length::Fill),
                    text(format_disappearing_label(current_secs))
                        .size(11)
                        .color(if current_secs > 0 { ACCENT_BRIGHT } else { pal.text_subtle }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                row![
                    timer_chip("Desativadas", 0),
                    timer_chip("24h", 86_400),
                    timer_chip("7 dias", 604_800),
                    timer_chip("90 dias", 7_776_000),
                ]
                .spacing(6)
                .wrap(),
                h_divider(),
                text("Exportar conversa").size(12.5).color(pal.text_primary),
                row![
                    button(
                        row![
                            icons::icon(icons::DOWNLOAD, 13.0, pal.text_primary),
                            text("Exportar (.txt)").size(11.5).color(pal.text_primary),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::ExportChat {
                        chat_jid: jid_owned.clone(),
                        with_media: false,
                    })
                    .padding([7, 10])
                    .style(ghost_pill_button_style),
                    button(
                        row![
                            icons::icon(icons::ARCHIVE, 13.0, pal.text_primary),
                            text("Exportar com mídias (.zip)").size(11.5).color(pal.text_primary),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::ExportChat {
                        chat_jid: jid_owned.clone(),
                        with_media: true,
                    })
                    .padding([7, 10])
                    .style(ghost_pill_button_style),
                ]
                .spacing(6)
                .wrap(),
            ]
            .spacing(10),
        )
        .width(Length::Fill)
        .padding(12)
        .style(info_section_card_style)
        .into()
    }

    pub(super) fn view_right_panel<'a>(&'a self, panel: &'a RightPanel) -> Element<'a, Message> {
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
            RightPanel::StarredMessages { items } => self.view_starred_messages_panel(items),
            RightPanel::MyProfile => self.view_my_profile_panel(),
            RightPanel::Settings => self.view_settings_panel(),
        };

        container(content)
            .width(Length::Fixed(RIGHT_PANEL_WIDTH))
            .height(Length::Fill)
            .style(sidebar_style)
            .into()
    }

    pub(super) fn view_drawer_header<'a>(&self, title: &'a str, show_back: bool) -> Element<'a, Message> {
        let mut r = row![].spacing(10).align_y(Alignment::Center);
        if show_back {
            r = r.push(
                button(
                    container(icons::icon(icons::BACK, 19.0, self.palette().text_primary))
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
            .push(text(title).size(15.5).color(self.palette().text_primary).width(Length::Fill))
            .push(
                button(
                    container(icons::icon(icons::CLOSE, 18.0, self.palette().text_muted))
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

    pub(super) fn view_message_info_panel<'a>(&'a self, info: &'a MessageInfoState) -> Element<'a, Message> {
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
                    .color(self.palette().text_primary),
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
            .style(|theme| bubble_style(theme, true, true));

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
                    receipt_tick_icon(msg.status, 17.0, self.palette().text_muted),
                    text(status_label)
                        .size(12.5)
                        .color(if msg.status.is_read_or_played() {
                            RECEIPT_BLUE
                        } else {
                            self.palette().text_muted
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
                    .color(self.palette().text_primary),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8);

        if read_entries.is_empty() {
            read_col = read_col.push(
                text("Nenhuma confirmação de visualização ainda.")
                    .size(12)
                    .color(self.palette().text_subtle),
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
                icons::icon(icons::DOUBLE_CHECK, 16.0, self.palette().text_muted),
                text(format!("Entregue a ({})", delivered_entries.len()))
                    .size(13)
                    .color(self.palette().text_primary),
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
            deliv_col = deliv_col.push(text(empty_msg).size(12).color(self.palette().text_subtle));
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

    pub(super) fn view_receipt_person_row<'a>(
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
                    .color(self.palette().text_primary)
                    .wrapping(text::Wrapping::None),
                text(subtitle)
                    .size(11)
                    .color(self.palette().text_muted)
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

    pub(super) fn view_contact_profile_panel<'a>(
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
                icons::icon(icons::EXPAND, 12.0, self.palette().text_subtle),
                text("Clique na foto para ampliar")
                    .size(10.5)
                    .color(self.palette().text_subtle),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            text(&data.display_name)
                .size(18.5)
                .color(self.palette().text_primary),
        ]
        .spacing(6)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        if let Some(phone) = &data.phone_number {
            if phone != &data.display_name {
                hero = hero.push(text(phone).size(13).color(self.palette().text_muted));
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
                        text(about).size(13).color(self.palette().text_primary),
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
                        .color(self.palette().text_subtle),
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
                text("Mídias, links e documentos").size(12.5).color(self.palette().text_primary),
                Space::new().width(Length::Fill),
                text(&data.shared_scope_label).size(10.5).color(self.palette().text_subtle),
            ]
            .align_y(Alignment::Center),
            tabs_row,
        ]
        .spacing(10)
        .width(Length::Fill);
        shared_col = shared_col.push(self.view_shared_items_tab(
            &data.shared,
            active_tab,
            now_date,
            data.dm_chat_jid.as_deref().or(common_gid),
        ));
        body_col = body_col.push(
            container(shared_col)
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
        );

        let target_chat_jid = data
            .dm_chat_jid
            .as_deref()
            .or(common_gid)
            .unwrap_or(data.jid.as_str());
        body_col = body_col.push(self.view_chat_privacy_and_export_card(target_chat_jid));

        // Grupos em comum
        if !data.common_groups.is_empty() {
            let mut groups_col = column![
                text(format!("Grupos em comum ({})", data.common_groups.len()))
                    .size(12.5)
                    .color(self.palette().text_primary),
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
                                .color(self.palette().text_primary)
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

    pub(super) fn view_group_info_panel<'a>(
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

        let pal = self.palette();
        let name_block: Element<'a, Message> = if let Some(ref draft_subj) = self.editing_group_subject {
            row![
                text_input("Nome do grupo", draft_subj)
                    .on_input(Message::GroupSubjectInputChanged)
                    .on_submit(Message::SaveGroupSubject)
                    .padding([6, 10])
                    .size(14)
                    .style(pill_input_style)
                    .width(Length::Fill),
                button(icons::icon(icons::CHECK, 16.0, Color::BLACK))
                    .on_press(Message::SaveGroupSubject)
                    .padding([6, 8])
                    .style(accent_pill_button_style),
                button(icons::icon(icons::CLOSE, 15.0, pal.text_muted))
                    .on_press(Message::CancelEditGroupSubject)
                    .padding([6, 6])
                    .style(icon_ghost_button_style),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
        } else {
            row![
                text(&data.name).size(18.5).color(pal.text_primary),
                button(icons::icon(icons::EDIT, 14.0, pal.text_muted))
                    .on_press(Message::StartEditGroupSubject(data.name.clone()))
                    .padding(4)
                    .style(icon_ghost_button_style),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        };

        let invite_btn = button(
            row![
                icons::icon(icons::LINK, 14.0, WA_GREEN),
                text("Link de convite").size(12).color(WA_GREEN),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .on_press(Message::RequestGroupInviteLink(data.jid.clone()))
        .padding([6, 12])
        .style(secondary_pill_button_style);

        let hero = column![
            clickable_avatar,
            row![
                icons::icon(icons::EXPAND, 12.0, pal.text_subtle),
                text("Clique na foto para ampliar")
                    .size(10.5)
                    .color(pal.text_subtle),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            name_block,
            text(count_label).size(12.5).color(pal.text_muted),
            invite_btn,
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

        let desc_widget: Element<'a, Message> = if let Some(ref draft_desc) = self.editing_group_description {
            column![
                text("Descrição").size(11.5).color(ACCENT_BRIGHT),
                text_input("Descrição do grupo", draft_desc)
                    .on_input(Message::GroupDescriptionInputChanged)
                    .on_submit(Message::SaveGroupDescription)
                    .padding([6, 10])
                    .size(12.5)
                    .style(pill_input_style)
                    .width(Length::Fill),
                row![
                    button(text("Salvar").size(12).color(Color::BLACK))
                        .on_press(Message::SaveGroupDescription)
                        .padding([5, 12])
                        .style(accent_pill_button_style),
                    button(text("Cancelar").size(12).color(pal.text_muted))
                        .on_press(Message::CancelEditGroupDescription)
                        .padding([5, 10])
                        .style(ghost_pill_button_style),
                ]
                .spacing(6),
            ]
            .spacing(6)
            .into()
        } else {
            let desc_text = data.description.as_deref().unwrap_or("Sem descrição");
            column![
                row![
                    text("Descrição").size(11.5).color(ACCENT_BRIGHT).width(Length::Fill),
                    button(icons::icon(icons::EDIT, 13.0, pal.text_muted))
                        .on_press(Message::StartEditGroupDescription(
                            data.description.clone().unwrap_or_default(),
                        ))
                        .padding(3)
                        .style(icon_ghost_button_style),
                ]
                .align_y(Alignment::Center),
                text(desc_text).size(12.5).color(if data.description.is_some() {
                    pal.text_primary
                } else {
                    pal.text_subtle
                }),
            ]
            .spacing(4)
            .into()
        };
        body_col = body_col.push(
            container(desc_widget)
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
        );
        if loading && data.description.is_none() {
            body_col = body_col.push(
                container(
                    text("Sincronizando participantes e descrição...")
                        .size(11.5)
                        .color(pal.text_subtle),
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
                        .color(self.palette().text_subtle),
                );
            } else {
                for p in &data.participants {
                    let av = self.view_avatar(&p.jid, &p.display_name, false, 34.0, true);
                    let mut top = row![
                        text(truncate_chars(&p.display_name, 22))
                            .size(13)
                            .color(self.palette().text_primary)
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
                                    background: Some(Background::Color(self.palette().bg_chip_active)),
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
                                    .color(self.palette().text_muted)
                                    .wrapping(text::Wrapping::None),
                            );
                        }
                    }

                    let member_menu_open =
                        self.open_group_member_menu.as_deref() == Some(p.jid.as_str());
                    let identity_btn = button(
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
                    .style(menu_item_style);

                    let mut top_member_row = row![identity_btn]
                        .spacing(4)
                        .align_y(Alignment::Center)
                        .width(Length::Fill);

                    if !p.is_super_admin {
                        top_member_row = top_member_row.push(
                            button(
                                container(icons::icon(
                                    icons::MORE_VERT,
                                    16.0,
                                    if member_menu_open {
                                        WA_GREEN
                                    } else {
                                        self.palette().text_muted
                                    },
                                ))
                                .width(Length::Fill)
                                .height(Length::Fill)
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center),
                            )
                            .on_press(Message::ToggleGroupMemberMenu(p.jid.clone()))
                            .width(Length::Fixed(28.0))
                            .height(Length::Fixed(28.0))
                            .padding(0)
                            .style(icon_ghost_button_style),
                        );
                    }

                    let mut member_row = column![top_member_row].spacing(2);

                    if !p.is_super_admin && member_menu_open {
                        let admin_label = if p.is_admin {
                            "Remover admin"
                        } else {
                            "Promover a admin"
                        };
                        let admin_action = if p.is_admin {
                            GroupMemberAction::Demote
                        } else {
                            GroupMemberAction::Promote
                        };
                        member_row = member_row.push(
                            container(
                                row![
                                    button(text(admin_label).size(11.5).color(WA_GREEN))
                                        .on_press(Message::GroupMemberQuickAction {
                                            group_jid: data.jid.clone(),
                                            participant_jid: p.jid.clone(),
                                            action: admin_action,
                                        })
                                        .padding([4, 10])
                                        .style(secondary_pill_button_style),
                                    button(text("Remover do grupo").size(11.5).color(DANGER))
                                        .on_press(Message::GroupMemberQuickAction {
                                            group_jid: data.jid.clone(),
                                            participant_jid: p.jid.clone(),
                                            action: GroupMemberAction::Remove,
                                        })
                                        .padding([4, 10])
                                        .style(ghost_pill_button_style),
                                ]
                                .spacing(6),
                            )
                            .padding(iced::Padding {
                                top: 2.0,
                                right: 6.0,
                                bottom: 6.0,
                                left: 48.0,
                            }),
                        );
                    }

                    members_col = members_col.push(member_row);
                }
            }
            tab_card = tab_card.push(members_col);
        } else {
            tab_card = tab_card.push(self.view_shared_items_tab(
                &data.shared,
                tab,
                now_date,
                Some(data.jid.as_str()),
            ));
        }

        body_col = body_col.push(
            container(tab_card)
                .width(Length::Fill)
                .padding(12)
                .style(info_section_card_style),
        );

        body_col = body_col.push(self.view_chat_privacy_and_export_card(&data.jid));

        body_col = body_col.push(
            button(
                row![
                    icons::icon(icons::LOGOUT_GROUP, 16.0, DANGER),
                    text("Sair do grupo").size(13).color(DANGER),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press(Message::RequestLeaveGroup(data.jid.clone()))
            .padding([10, 14])
            .width(Length::Fill)
            .style(|theme, status| danger_outline_button_style(theme, true, status)),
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

    pub(super) fn view_shared_items_tab<'a>(
        &'a self,
        shared: &'a SharedItemsBundle,
        tab: InfoTab,
        now_date: NaiveDate,
        chat_jid: Option<&'a str>,
    ) -> Element<'a, Message> {
        let mut list = column![].spacing(6).width(Length::Fill);
        match tab {
            InfoTab::Media => {
                if shared.media.is_empty() {
                    return text("Nenhuma mídia encontrada nas mensagens recentes.")
                        .size(12)
                        .color(self.palette().text_subtle)
                        .into();
                }
                let mut grid = column![].spacing(6).width(Length::Fill);
                let items: Vec<_> = shared.media.iter().take(42).collect();
                for chunk in items.chunks(3) {
                    let mut row_cells = row![].spacing(6).width(Length::Fill);
                    for item in chunk {
                        let is_video = item.kind == ChatMediaKind::Video;
                        let preview_path = if is_video {
                            item.thumb_path.as_deref()
                        } else {
                            item.local_path.as_deref().or(item.thumb_path.as_deref())
                        };
                        let handle_opt = preview_path.and_then(|p| self.media_handles.get(p));
                        let bg_visual: Element<'a, Message> = if let Some(handle) = handle_opt {
                            image(handle.clone())
                                .width(Length::Fixed(MEDIA_GRID_CELL))
                                .height(Length::Fixed(MEDIA_GRID_CELL))
                                .content_fit(ContentFit::Cover)
                                .into()
                        } else {
                            let fallback_icon = match item.kind {
                                ChatMediaKind::Video => icons::VIDEO,
                                ChatMediaKind::Sticker => icons::STICKER,
                                _ => icons::IMAGE,
                            };
                            container(icons::icon(fallback_icon, 24.0, self.palette().text_muted))
                                .width(Length::Fixed(MEDIA_GRID_CELL))
                                .height(Length::Fixed(MEDIA_GRID_CELL))
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center)
                                .style(media_grid_cell_style)
                                .into()
                        };

                        let mut stack = Stack::new()
                            .width(Length::Fixed(MEDIA_GRID_CELL))
                            .height(Length::Fixed(MEDIA_GRID_CELL))
                            .push(bg_visual);

                        if is_video {
                            stack = stack.push(
                                container(
                                    container(icons::icon(icons::PLAY, 16.0, Color::WHITE))
                                        .width(Length::Fixed(30.0))
                                        .height(Length::Fixed(30.0))
                                        .align_x(Alignment::Center)
                                        .align_y(Alignment::Center)
                                        .style(media_circle_overlay_style),
                                )
                                .width(Length::Fill)
                                .height(Length::Fill)
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center),
                            );
                            if let Some(dur) = item.duration_secs {
                                stack = stack.push(
                                    container(
                                        container(
                                            text(format_media_duration(dur))
                                                .size(9.5)
                                                .color(Color::WHITE),
                                        )
                                        .padding([2, 5])
                                        .style(media_badge_pill_style),
                                    )
                                    .width(Length::Fill)
                                    .height(Length::Fill)
                                    .padding(4)
                                    .align_x(Alignment::Start)
                                    .align_y(Alignment::End),
                                );
                            }
                        }

                        let cell_container = container(stack)
                            .width(Length::Fixed(MEDIA_GRID_CELL))
                            .height(Length::Fixed(MEDIA_GRID_CELL))
                            .clip(true)
                            .style(media_grid_cell_style);

                        let on_press_msg = if let Some(ref lp) = item.local_path {
                            if is_video {
                                Some(Message::OpenVideoModal {
                                    local_path: lp.clone(),
                                    caption: (!item.caption.trim().is_empty())
                                        .then(|| item.caption.clone()),
                                    is_gif: false,
                                })
                            } else {
                                Some(Message::OpenMediaLightbox {
                                    local_path: lp.clone(),
                                    caption: (!item.caption.trim().is_empty())
                                        .then(|| item.caption.clone()),
                                    file_name: file_name_from_path(lp),
                                })
                            }
                        } else {
                            chat_jid.map(|cj| Message::DownloadMediaInChat {
                                chat_jid: cj.to_string(),
                                message_id: item.message_id.clone(),
                            })
                        };

                        let cell: Element<'a, Message> = if let Some(msg) = on_press_msg {
                            mouse_area(cell_container)
                                .interaction(iced::mouse::Interaction::Pointer)
                                .on_press(msg)
                                .into()
                        } else {
                            cell_container.into()
                        };
                        row_cells = row_cells.push(cell);
                    }
                    grid = grid.push(row_cells);
                }
                return grid.into();
            }
            InfoTab::Links => {
                if shared.links.is_empty() {
                    return text("Nenhum link encontrado nas mensagens recentes.")
                        .size(12)
                        .color(self.palette().text_subtle)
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
                                        background: Some(Background::Color(self.palette().bg_surface)),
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
                                    .color(self.palette().text_muted),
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
                        .color(self.palette().text_subtle)
                        .into();
                }
                for doc in shared.documents.iter().take(40) {
                    let doc_name = doc
                        .file_name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| (!doc.caption.trim().is_empty()).then_some(doc.caption.as_str()))
                        .unwrap_or("Documento");
                    let badge = document_badge_info(doc_name);
                    let mut meta_parts = Vec::new();
                    if let Some(len) = doc.file_length
                        && len > 0
                    {
                        meta_parts.push(format_file_size(len));
                    }
                    meta_parts.push(doc.sender_name.clone());
                    meta_parts.push(format_chat_list_time(doc.timestamp, now_date));

                    let mut actions_row = row![].spacing(6).align_y(Alignment::Center);
                    if let Some(ref lp) = doc.local_path
                        && !lp.is_empty()
                    {
                        let save_name = doc_name.to_string();
                        actions_row = actions_row
                            .push(
                                button(text("Abrir").size(10.5).color(Color::BLACK))
                                    .on_press(Message::OpenDocumentFile(lp.clone()))
                                    .padding([3, 9])
                                    .style(accent_pill_button_style),
                            )
                            .push(
                                button(text("Salvar como").size(10.5).color(self.palette().text_primary))
                                    .on_press(Message::SaveMediaAs {
                                        source_path: lp.clone(),
                                        file_name: save_name,
                                    })
                                    .padding([3, 9])
                                    .style(secondary_pill_button_style),
                            );
                    } else if let Some(cj) = chat_jid {
                        actions_row = actions_row.push(
                            button(
                                row![
                                    icons::icon(icons::DOWNLOAD, 12.0, self.palette().text_primary),
                                    text("Baixar").size(10.5).color(self.palette().text_primary),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .on_press(Message::DownloadMediaInChat {
                                chat_jid: cj.to_string(),
                                message_id: doc.message_id.clone(),
                            })
                            .padding([3, 9])
                            .style(secondary_pill_button_style),
                        );
                    }

                    let badge_color = badge.color;
                    list = list.push(
                        container(
                            column![
                                row![
                                    container(
                                        text(badge.label)
                                            .size(10.0)
                                            .color(Color::WHITE),
                                    )
                                    .width(Length::Fixed(38.0))
                                    .height(Length::Fixed(40.0))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center)
                                    .style(move |_| doc_badge_style(badge_color)),
                                    column![
                                        text(truncate_chars(doc_name, 28))
                                            .size(12.5)
                                            .color(self.palette().text_primary),
                                        text(meta_parts.join(" · "))
                                            .size(10.5)
                                            .color(self.palette().text_muted),
                                    ]
                                    .spacing(2)
                                    .width(Length::Fill),
                                ]
                                .spacing(10)
                                .align_y(Alignment::Center),
                                actions_row,
                            ]
                            .spacing(6),
                        )
                        .padding([8, 10])
                        .width(Length::Fill)
                        .style(shared_item_row_style),
                    );
                }
            }
            InfoTab::Members => {}
        }
        list.into()
    }

    pub(super) fn view_my_profile_panel(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let me = self.status_groups.iter().find(|g| g.is_me);
        let my_name = me
            .map(|g| safe_display_name(&g.sender_name, &g.sender_jid))
            .filter(|n| !n.is_empty() && n != "Contato")
            .unwrap_or_else(|| "Minha conta".to_string());
        let my_phone = me
            .and_then(|g| format_own_identity_phone(&g.sender_jid))
            .unwrap_or_else(|| "Conectado ao WhatsApp".to_string());

        let conn_label = match &self.status {
            ConnectionStatus::Connected => "Online e sincronizado",
            ConnectionStatus::Connecting => "Conectando...",
            ConnectionStatus::AwaitingQr => "Aguardando QR Code",
            ConnectionStatus::Disconnected(_) => "Desconectado",
            ConnectionStatus::LoggedOut => "Sessão encerrada",
        };

        let body = column![
            container(
                column![
                    self.view_own_avatar_circle(112.0),
                    Space::new().height(6.0),
                    text(my_name).size(19).color(pal.text_primary),
                    text(my_phone).size(13).color(pal.text_muted),
                ]
                .spacing(4)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([20, 14])
            .style(info_section_card_style),
            container(
                column![
                    text("Status da conexão").size(11.5).color(ACCENT_BRIGHT),
                    text(conn_label).size(13.5).color(pal.text_primary),
                ]
                .spacing(4)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding(14)
            .style(info_section_card_style),
            button(
                row![
                    icons::icon(icons::STATUS_RING, 16.0, Color::BLACK),
                    text("Atualizar meu Status").size(13).color(Color::BLACK),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press(Message::OpenStatusFromProfile)
            .padding([10, 16])
            .width(Length::Fill)
            .style(accent_pill_button_style),
            button(
                row![
                    icons::icon(icons::SETTINGS, 16.0, pal.text_primary),
                    text("Configurações").size(13).color(pal.text_primary),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press(Message::OpenSettingsPanel)
            .padding([10, 16])
            .width(Length::Fill)
            .style(secondary_pill_button_style),
        ]
        .spacing(12)
        .padding([16, 14])
        .width(Length::Fill);

        column![
            self.view_drawer_header("Meu Perfil", false),
            h_divider(),
            scrollable(body)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    pub(super) fn view_starred_messages_panel<'a>(
        &'a self,
        items: &'a [ChatMessage],
    ) -> Element<'a, Message> {
        let pal = self.palette();
        let mut col = column![].spacing(8).padding(14).width(Length::Fill);
        if items.is_empty() {
            col = col.push(
                container(
                    text("Nenhuma mensagem favorita ainda.")
                        .size(13)
                        .color(pal.text_muted),
                )
                .padding(24)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        } else {
            for msg in items {
                let chat_name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == msg.chat_jid)
                    .map(|c| c.name.as_str())
                    .unwrap_or("Conversa");
                let body_preview = if msg.body.trim().is_empty() {
                    msg.media
                        .as_ref()
                        .map(|m| m.kind.label_pt().to_string())
                        .unwrap_or_else(|| "Mensagem".to_string())
                } else {
                    truncate_chars(&collapse_preview_whitespace(&msg.body), 90)
                };
                col = col.push(
                    button(
                        column![
                            row![
                                icons::icon(icons::STAR_FILLED, 12.0, STAR_GOLD),
                                text(chat_name).size(12).color(WA_GREEN).width(Length::Fill),
                                text(format_clock_time(msg.timestamp))
                                    .size(10.5)
                                    .color(pal.text_muted),
                            ]
                            .spacing(5)
                            .align_y(Alignment::Center),
                            text(body_preview).size(12.5).color(pal.text_primary),
                        ]
                        .spacing(4)
                        .width(Length::Fill),
                    )
                    .on_press(Message::OpenMessageFromStarred {
                        chat_jid: msg.chat_jid.clone(),
                        message_id: msg.id.clone(),
                    })
                    .padding([8, 10])
                    .width(Length::Fill)
                    .style(menu_item_style),
                );
            }
        }

        column![
            self.view_drawer_header("Mensagens favoritas", false),
            h_divider(),
            scrollable(col)
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

}
