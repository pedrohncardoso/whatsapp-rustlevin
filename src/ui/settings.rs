use iced::widget::{button, checkbox, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Color, Element, Length};

use crate::icons;
use crate::security;

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::App;

impl App {
    pub(super) fn view_settings_sidebar(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let header = container(
            row![text("Configurações").size(20).color(pal.text_primary)]
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([12, 16]);

        let list = column![
            container(
                row![
                    self.view_own_avatar_circle(52.0),
                    column![
                        text("Minha conta").size(15.5).color(pal.text_primary),
                        text("Preferências do aplicativo")
                            .size(12.5)
                            .color(pal.text_muted),
                    ]
                    .spacing(2),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([12, 14]),
            h_divider(),
            button(
                row![
                    icons::icon(icons::LOGOUT, 18.0, DANGER),
                    text("Sair da conta").size(14).color(DANGER),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .on_press(Message::Logout)
            .padding([12, 16])
            .width(Length::Fill)
            .style(menu_item_style),
        ]
        .width(Length::Fill);

        container(column![header, list].width(Length::Fill).height(Length::Fill))
            .width(Length::Fixed(360.0))
            .height(Length::Fill)
            .style(sidebar_style)
            .into()
    }

    pub(super) fn view_settings_main_panel(&self) -> Element<'_, Message> {
        let body = container(
            scrollable(self.view_settings_body())
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .max_width(640.0)
        .width(Length::Fill)
        .height(Length::Fill);

        column![
            self.view_drawer_header("Configurações", false),
            h_divider(),
            container(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .style(chat_canvas_style),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    pub(super) fn view_settings_panel(&self) -> Element<'_, Message> {
        column![
            self.view_drawer_header("Configurações", false),
            h_divider(),
            scrollable(self.view_settings_body())
                .direction(thin_scrollbar_direction())
                .style(thin_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    pub(super) fn view_settings_body(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let theme_row = row![
            button(
                row![
                    icons::icon(icons::MOON, 14.0, if !self.settings.theme_light { ACCENT_BRIGHT } else { pal.text_muted }),
                    text("Escuro").size(12.5).color(if !self.settings.theme_light { ACCENT_BRIGHT } else { pal.text_primary }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SetThemeLight(false))
            .padding([7, 14])
            .style({
                let active = !self.settings.theme_light;
                move |theme, status| chip_style(theme, active, status)
            }),
            button(
                row![
                    icons::icon(icons::SUN, 14.0, if self.settings.theme_light { ACCENT_BRIGHT } else { pal.text_muted }),
                    text("Claro").size(12.5).color(if self.settings.theme_light { ACCENT_BRIGHT } else { pal.text_primary }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SetThemeLight(true))
            .padding([7, 14])
            .style({
                let active = self.settings.theme_light;
                move |theme, status| chip_style(theme, active, status)
            }),
        ]
        .spacing(8);

        let font_chip = |label: &'static str, scale: f32| {
            let active = (self.settings.font_scale - scale).abs() < 0.03;
            button(text(label).size(12).color(if active {
                ACCENT_BRIGHT
            } else {
                pal.text_primary
            }))
            .on_press(Message::SetFontScale(scale))
            .padding([6, 10])
            .style(move |theme, status| chip_style(theme, active, status))
        };

        let body = column![
            container(
                column![
                    text("Tema").size(12.5).color(WA_GREEN),
                    theme_row,
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            container(
                column![
                    text("Papel de parede do chat").size(12.5).color(WA_GREEN),
                    checkbox(self.settings.wallpaper_enabled)
                        .label("Exibir padrão sutil atrás das mensagens")
                        .on_toggle(Message::ToggleWallpaper)
                        .size(16)
                        .text_size(12.5),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            container(
                column![
                    text("Tamanho da fonte").size(12.5).color(WA_GREEN),
                    row![
                        font_chip("Pequena", 0.9),
                        font_chip("Normal", 1.0),
                        font_chip("Grande", 1.15),
                    ]
                    .spacing(6),
                    text(format!(
                        "Prévia: Olá! ({:.0}%)",
                        self.settings.font_scale * 100.0
                    ))
                    .size(scaled_font_size(14.0, self.settings.font_scale))
                    .color(pal.text_primary),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            container(
                column![
                    text("Notificações e sons").size(12.5).color(WA_GREEN),
                    checkbox(self.settings.notifications_enabled)
                        .label("Mostrar notificações do sistema")
                        .on_toggle(Message::ToggleNotificationsEnabled)
                        .size(16)
                        .text_size(12.5),
                    checkbox(self.settings.sound_enabled)
                        .label("Reproduzir som ao receber mensagem")
                        .on_toggle(Message::ToggleSoundEnabled)
                        .size(16)
                        .text_size(12.5),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            container(
                column![
                    text("Desktop e bandeja").size(12.5).color(WA_GREEN),
                    checkbox(self.settings.minimize_to_tray)
                        .label("Minimizar para a bandeja do sistema ao fechar")
                        .on_toggle(Message::ToggleMinimizeToTray)
                        .size(16)
                        .text_size(12.5),
                    checkbox(self.settings.pause_external_media)
                        .label("Pausar mídia externa (Spotify/YouTube) ao ouvir ou gravar áudio")
                        .on_toggle(Message::TogglePauseExternalMedia)
                        .size(16)
                        .text_size(12.5),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
            self.view_security_lock_card(),
            container(
                column![
                    text("Armazenamento").size(12.5).color(WA_GREEN),
                    text(format!(
                        "Cache local: {}",
                        format_bytes_human(self.media_cache_bytes)
                    ))
                    .size(13)
                    .color(pal.text_primary),
                    button(
                        row![
                            icons::icon(icons::TRASH, 14.0, DANGER),
                            text("Limpar cache de mídias").size(12.5).color(DANGER),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::ClearMediaCache)
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(|theme, status| danger_outline_button_style(theme, true, status)),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style),
        ]
        .spacing(12)
        .padding(14)
        .width(Length::Fill);

        body.into()
    }

    pub(super) fn view_security_lock_card(&self) -> Element<'_, Message> {
        let pal = self.palette();
        let configured = security::is_app_lock_configured();
        let status_label = if configured {
            "Bloqueio ativo (Windows DPAPI)"
        } else {
            "Desativado"
        };

        let mut col = column![
            row![
                icons::icon(icons::LOCK, 14.0, WA_GREEN),
                text("Segurança e Bloqueio").size(12.5).color(WA_GREEN),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text(status_label)
                .size(12)
                .color(if configured { ACCENT_BRIGHT } else { pal.text_muted }),
        ]
        .spacing(8);

        if configured {
            col = col.push(
                text_input("Senha atual", &self.lock_setup_current)
                    .secure(true)
                    .on_input(Message::LockSetupCurrentChanged)
                    .padding([7, 10])
                    .size(12.5)
                    .style(pill_input_style),
            );
        }

        col = col
            .push(
                text_input(
                    if configured { "Nova senha (opcional, mín. 4)" } else { "Nova senha (mín. 4 caracteres)" },
                    &self.lock_setup_new,
                )
                .secure(true)
                .on_input(Message::LockSetupNewChanged)
                .padding([7, 10])
                .size(12.5)
                .style(pill_input_style),
            )
            .push(
                text_input("Confirmar nova senha", &self.lock_setup_confirm)
                    .secure(true)
                    .on_input(Message::LockSetupConfirmChanged)
                    .on_submit(Message::SaveAppLock)
                    .padding([7, 10])
                    .size(12.5)
                    .style(pill_input_style),
            );

        if let Some((ref msg, is_err)) = self.lock_setup_feedback {
            col = col.push(
                text(msg)
                    .size(11.5)
                    .color(if is_err { DANGER } else { ACCENT_BRIGHT }),
            );
        }

        let mut btn_row = row![
            button(
                text(if configured { "Alterar senha" } else { "Ativar bloqueio" })
                    .size(12)
                    .color(Color::BLACK),
            )
            .on_press(Message::SaveAppLock)
            .padding([7, 12])
            .style(accent_pill_button_style),
        ]
        .spacing(6);

        if configured {
            btn_row = btn_row.push(
                button(text("Remover senha").size(12).color(DANGER))
                    .on_press(Message::RemoveAppLock)
                    .padding([7, 12])
                    .style(|theme, status| danger_outline_button_style(theme, true, status)),
            );
        }

        col = col.push(btn_row.wrap());

        let lock_chip = |label: &'static str, minutes: u32| {
            let active = self.settings.auto_lock_minutes == minutes;
            button(
                text(label)
                    .size(11.5)
                    .color(if active { ACCENT_BRIGHT } else { pal.text_primary }),
            )
            .on_press(Message::SetAutoLockMinutes(minutes))
            .padding([5, 8])
            .style(move |theme, status| chip_style(theme, active, status))
        };

        col = col
            .push(h_divider())
            .push(text("Bloqueio automático por inatividade").size(12).color(pal.text_muted))
            .push(
                row![
                    lock_chip("Nunca", 0),
                    lock_chip("1 min", 1),
                    lock_chip("5 min", 5),
                    lock_chip("15 min", 15),
                    lock_chip("30 min", 30),
                ]
                .spacing(5)
                .wrap(),
            );

        if configured {
            col = col.push(
                button(
                    row![
                        icons::icon(icons::LOCK, 13.0, pal.text_primary),
                        text("Bloquear agora (Ctrl+L)").size(12).color(pal.text_primary),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::LockAppNow)
                .padding([7, 12])
                .width(Length::Fill)
                .style(ghost_pill_button_style),
            );
        }

        container(col)
            .padding(12)
            .width(Length::Fill)
            .style(info_section_card_style)
            .into()
    }

}
