use iced::widget::{button, checkbox, column, container, row, scrollable, text};
use iced::{Alignment, Element, Length};

use crate::icons;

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

}
