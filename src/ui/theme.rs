use iced::border::Radius;
use iced::widget::{
    Space, button, container, qr_code, row, scrollable, slider, text, text_editor, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Theme, Vector};

use crate::icons;
use crate::models::MessageReceiptStatus;

use super::state::{InfoTab, Message, StatusRingState};

pub(super) const BG_RAIL: Color = Color::from_rgb(0.114, 0.122, 0.122); // #1D1F1F

pub(super) const BG_SIDEBAR: Color = Color::from_rgb(0.086, 0.090, 0.090); // #161717

pub(super) const BG_HEADER: Color = Color::from_rgb(0.086, 0.090, 0.090); // #161717

pub(super) const BG_CHAT_CANVAS: Color = Color::from_rgb(0.051, 0.055, 0.055); // #0D0E0E

pub(super) const BG_SURFACE: Color = Color::from_rgb(0.141, 0.149, 0.149); // #242626

pub(super) const BG_CHAT_HOVER: Color = Color::from_rgb(0.125, 0.133, 0.133); // #202222

pub(super) const BG_CHAT_ACTIVE: Color = Color::from_rgb(0.180, 0.184, 0.184); // #2E2F2F

pub(super) const BG_BUBBLE_OUT: Color = Color::from_rgb(0.078, 0.302, 0.216); // #144D37

pub(super) const BG_BUBBLE_IN: Color = Color::from_rgb(0.141, 0.149, 0.149); // #242626

pub(super) const BG_QUOTE_IN: Color = Color::from_rgb(0.102, 0.110, 0.110); // #1A1C1C

pub(super) const BG_QUOTE_OUT: Color = Color::from_rgb(0.055, 0.231, 0.165); // #0E3B2A

pub(super) const BG_CHIP_ACTIVE: Color = Color::from_rgb(0.063, 0.208, 0.161); // #103529

pub(super) const BG_MENU: Color = Color::from_rgb(0.137, 0.145, 0.145); // #232525

pub(super) const BG_DATE_PILL: Color = Color::from_rgb(0.114, 0.122, 0.122); // #1D1F1F

pub(super) const BG_MODAL: Color = Color::from_rgb(0.114, 0.122, 0.122); // #1D1F1F

pub(super) const BG_BACKDROP: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.65);

pub(super) const BG_ERROR: Color = Color::from_rgb(0.420, 0.125, 0.145);

pub(super) const BG_INFO: Color = Color::from_rgb(0.063, 0.250, 0.175);

pub(super) const ACCENT: Color = Color::from_rgb(0.129, 0.753, 0.388); // #21C063

pub(super) const ACCENT_BRIGHT: Color = Color::from_rgb(0.145, 0.827, 0.400); // #25D366

pub(super) const TEXT_PRIMARY: Color = Color::from_rgb(0.945, 0.949, 0.953); // #F1F2F3

pub(super) const TEXT_MUTED: Color = Color::from_rgb(0.557, 0.576, 0.588); // #8E9396

pub(super) const TEXT_SUBTLE: Color = Color::from_rgb(0.420, 0.443, 0.459); // #6B7175

pub(super) const BORDER_SUBTLE: Color = Color::from_rgb(0.149, 0.157, 0.157); // #262828

pub(super) const DANGER: Color = Color::from_rgb(0.945, 0.361, 0.427); // #F15C6D

pub(super) const STATUS_WARN: Color = Color::from_rgb(0.925, 0.706, 0.235);

pub(super) const RECEIPT_BLUE: Color = Color::from_rgb(0.325, 0.741, 0.922); // #53BDEB

pub(super) const BG_LIGHTBOX: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.88);

pub(super) const WA_GREEN: Color = Color::from_rgb(0.0, 0.659, 0.518); // #00A884

pub(super) const STAR_GOLD: Color = Color::from_rgb(0.961, 0.761, 0.259); // #F5C242

pub(super) const LINK_BLUE: Color = Color::from_rgb(0.325, 0.741, 0.922); // #53BDEB

pub(super) const STATUS_BG_COLORS: [u32; 8] = [
    0xFF005C4B, // WhatsApp teal dark
    0xFF1F7A8C, // ocean blue
    0xFF6B4C9A, // plum
    0xFFBF4E30, // terracotta
    0xFF2E7D32, // forest green
    0xFF37474F, // slate
    0xFFC2185B, // berry
    0xFF8C6D1F, // amber
];

#[derive(Debug, Clone, Copy)]
pub(super) struct UiPalette {
    pub(super) is_light: bool,
    pub(super) bg_rail: Color,
    pub(super) bg_sidebar: Color,
    pub(super) bg_header: Color,
    pub(super) bg_chat_canvas: Color,
    pub(super) bg_surface: Color,
    pub(super) bg_chat_hover: Color,
    pub(super) bg_chat_active: Color,
    pub(super) bg_bubble_out: Color,
    pub(super) bg_bubble_in: Color,
    pub(super) bg_quote_in: Color,
    pub(super) bg_quote_out: Color,
    pub(super) bg_chip_active: Color,
    pub(super) bg_menu: Color,
    pub(super) bg_date_pill: Color,
    pub(super) bg_modal: Color,
    pub(super) bg_code: Color,
    pub(super) text_primary: Color,
    pub(super) text_muted: Color,
    pub(super) text_subtle: Color,
    pub(super) border_subtle: Color,
    pub(super) link_color: Color,
}

impl UiPalette {
    pub(super) const fn dark() -> Self {
        Self {
            is_light: false,
            bg_rail: BG_RAIL,
            bg_sidebar: BG_SIDEBAR,
            bg_header: BG_HEADER,
            bg_chat_canvas: BG_CHAT_CANVAS,
            bg_surface: BG_SURFACE,
            bg_chat_hover: BG_CHAT_HOVER,
            bg_chat_active: BG_CHAT_ACTIVE,
            bg_bubble_out: BG_BUBBLE_OUT,
            bg_bubble_in: BG_BUBBLE_IN,
            bg_quote_in: BG_QUOTE_IN,
            bg_quote_out: BG_QUOTE_OUT,
            bg_chip_active: BG_CHIP_ACTIVE,
            bg_menu: BG_MENU,
            bg_date_pill: BG_DATE_PILL,
            bg_modal: BG_MODAL,
            bg_code: Color::from_rgba(0.0, 0.0, 0.0, 0.30),
            text_primary: TEXT_PRIMARY,
            text_muted: TEXT_MUTED,
            text_subtle: TEXT_SUBTLE,
            border_subtle: BORDER_SUBTLE,
            link_color: LINK_BLUE,
        }
    }

    pub(super) const fn light() -> Self {
        Self {
            is_light: true,
            bg_rail: Color::from_rgb(0.941, 0.949, 0.961),        // #F0F2F5
            bg_sidebar: Color::from_rgb(1.0, 1.0, 1.0),           // #FFFFFF
            bg_header: Color::from_rgb(0.941, 0.949, 0.961),      // #F0F2F5
            bg_chat_canvas: Color::from_rgb(0.937, 0.918, 0.886), // #EFEAE2
            bg_surface: Color::from_rgb(0.941, 0.949, 0.961),     // #F0F2F5
            bg_chat_hover: Color::from_rgb(0.961, 0.965, 0.969),  // #F5F6F7
            bg_chat_active: Color::from_rgb(0.910, 0.925, 0.937), // #E8ECEF
            bg_bubble_out: Color::from_rgb(0.851, 0.992, 0.827),  // #D9FDD3
            bg_bubble_in: Color::from_rgb(1.0, 1.0, 1.0),         // #FFFFFF
            bg_quote_in: Color::from_rgb(0.941, 0.949, 0.961),    // #F0F2F5
            bg_quote_out: Color::from_rgb(0.812, 0.945, 0.788),   // #CFF1C9
            bg_chip_active: Color::from_rgb(0.847, 0.953, 0.886), // #D8F3E2
            bg_menu: Color::from_rgb(1.0, 1.0, 1.0),              // #FFFFFF
            bg_date_pill: Color::from_rgb(1.0, 1.0, 1.0),         // #FFFFFF
            bg_modal: Color::from_rgb(1.0, 1.0, 1.0),             // #FFFFFF
            bg_code: Color::from_rgba(0.0, 0.0, 0.0, 0.08),
            text_primary: Color::from_rgb(0.067, 0.106, 0.129),   // #111B21
            text_muted: Color::from_rgb(0.400, 0.467, 0.506),     // #667781
            text_subtle: Color::from_rgb(0.525, 0.588, 0.627),    // #8696A0
            border_subtle: Color::from_rgb(0.886, 0.906, 0.918),  // #E2E7EA
            link_color: Color::from_rgb(0.008, 0.451, 0.761),     // #0273C2
        }
    }
}

pub(super) fn palette_for(theme: &Theme) -> UiPalette {
    match theme {
        Theme::Light => UiPalette::light(),
        _ => UiPalette::dark(),
    }
}

pub(super) fn color_from_argb(argb: u32) -> Color {
    let a = ((argb >> 24) & 0xFF) as f32 / 255.0;
    let r = ((argb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((argb >> 8) & 0xFF) as f32 / 255.0;
    let b = (argb & 0xFF) as f32 / 255.0;
    Color::from_rgba(r, g, b, if a <= 0.0 { 1.0 } else { a })
}

pub(super) fn scaled_font_size(base: f32, font_scale: f32) -> f32 {
    let clamped = font_scale.clamp(0.8, 1.3);
    (base * clamped).round()
}

pub(super) fn sender_name_color(sender: &str) -> Color {
    const PALETTE: [Color; 8] = [
        Color::from_rgb(0.325, 0.741, 0.922), // azul claro
        Color::from_rgb(0.953, 0.659, 0.255), // laranja suave
        Color::from_rgb(0.910, 0.451, 0.608), // rosa
        Color::from_rgb(0.569, 0.749, 0.365), // verde limão
        Color::from_rgb(0.749, 0.561, 0.953), // lilás
        Color::from_rgb(0.247, 0.788, 0.722), // turquesa
        Color::from_rgb(0.953, 0.502, 0.435), // coral
        Color::from_rgb(0.933, 0.808, 0.322), // amarelo
    ];
    let hash = sender
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

pub(super) fn avatar_fallback_color(jid: &str) -> Color {
    const PALETTE: [Color; 8] = [
        Color::from_rgb(0.082, 0.396, 0.376),
        Color::from_rgb(0.169, 0.353, 0.510),
        Color::from_rgb(0.369, 0.255, 0.467),
        Color::from_rgb(0.494, 0.267, 0.322),
        Color::from_rgb(0.510, 0.341, 0.169),
        Color::from_rgb(0.220, 0.416, 0.294),
        Color::from_rgb(0.192, 0.392, 0.478),
        Color::from_rgb(0.431, 0.325, 0.239),
    ];
    let hash = jid
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

pub(super) fn v_divider<'a>() -> Element<'a, Message> {
    container(Space::new().width(Length::Fixed(1.0)).height(Length::Fill))
        .style(divider_style)
        .into()
}

pub(super) fn h_divider<'a>() -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(Length::Fixed(1.0)))
        .style(divider_style)
        .into()
}

pub(super) fn divider_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).border_subtle)),
        ..Default::default()
    }
}

pub(super) fn thin_scrollbar_direction() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::new()
            .width(5.0)
            .margin(1.0)
            .scroller_width(5.0),
    )
}

pub(super) fn thin_scrollable_style(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let pal = palette_for(theme);
    let (rgb, alphas) = if pal.is_light {
        ((0.0, 0.0, 0.0), (0.34, 0.24, 0.14, 0.08))
    } else {
        ((1.0, 1.0, 1.0), (0.34, 0.26, 0.14, 0.08))
    };
    let scroller_color = match status {
        scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => Color::from_rgba(rgb.0, rgb.1, rgb.2, alphas.0),
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        } => Color::from_rgba(rgb.0, rgb.1, rgb.2, alphas.1),
        scrollable::Status::Hovered { .. } => Color::from_rgba(rgb.0, rgb.1, rgb.2, alphas.2),
        _ => Color::from_rgba(rgb.0, rgb.1, rgb.2, alphas.3),
    };
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: Background::Color(scroller_color),
            border: Border {
                radius: 3.0.into(),
                ..Default::default()
            },
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: Background::Color(pal.bg_surface),
            border: Border {
                color: pal.border_subtle,
                width: 1.0,
                radius: 12.0.into(),
            },
            shadow: Shadow::default(),
            icon: pal.text_muted,
        },
    }
}

pub(super) fn chat_canvas_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_chat_canvas)),
        text_color: Some(pal.text_primary),
        ..Default::default()
    }
}

pub(super) fn rail_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_rail)),
        ..Default::default()
    }
}

pub(super) fn sidebar_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_sidebar)),
        ..Default::default()
    }
}

pub(super) fn header_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_header)),
        ..Default::default()
    }
}

pub(super) fn reply_bar_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_rail)),
        ..Default::default()
    }
}

pub(super) fn search_pill_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_surface)),
        border: Border {
            radius: 18.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn composer_pill_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(palette_for(theme).bg_surface)),
        border: Border {
            radius: 24.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn date_pill_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_date_pill)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn menu_card_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_menu)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 12.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if pal.is_light { 0.16 } else { 0.5 }),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..Default::default()
    }
}

pub(super) fn modal_card_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_modal)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 16.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if pal.is_light { 0.22 } else { 0.6 }),
            offset: Vector::new(0.0, 10.0),
            blur_radius: 28.0,
        },
        ..Default::default()
    }
}

pub(super) fn white_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::WHITE)),
        border: Border {
            radius: 12.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn qr_style(_theme: &Theme) -> qr_code::Style {
    qr_code::Style {
        cell: Color::BLACK,
        background: Color::WHITE,
    }
}

pub(super) fn bubble_style_themed(
    theme: &Theme,
    from_me: bool,
    is_first_in_group: bool,
    highlighted: bool,
) -> container::Style {
    let pal = palette_for(theme);
    let radius = if is_first_in_group {
        if from_me {
            Radius {
                top_left: 10.0,
                top_right: 2.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            }
        } else {
            Radius {
                top_left: 2.0,
                top_right: 10.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            }
        }
    } else {
        Radius::from(10.0)
    };
    container::Style {
        background: Some(Background::Color(if from_me {
            pal.bg_bubble_out
        } else {
            pal.bg_bubble_in
        })),
        border: if highlighted {
            Border {
                color: WA_GREEN,
                width: 2.0,
                radius,
            }
        } else {
            Border {
                radius,
                ..Default::default()
            }
        },
        ..Default::default()
    }
}

pub(super) fn borderless_editor_style(theme: &Theme, _status: text_editor::Status) -> text_editor::Style {
    let pal = palette_for(theme);
    text_editor::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        placeholder: pal.text_muted,
        value: pal.text_primary,
        selection: Color::from_rgba(0.0, 0.659, 0.518, 0.35),
    }
}

pub(super) fn bubble_style(theme: &Theme, from_me: bool, is_first_in_group: bool) -> container::Style {
    let pal = palette_for(theme);
    let radius = if is_first_in_group {
        if from_me {
            Radius {
                top_left: 10.0,
                top_right: 2.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            }
        } else {
            Radius {
                top_left: 2.0,
                top_right: 10.0,
                bottom_right: 10.0,
                bottom_left: 10.0,
            }
        }
    } else {
        Radius::from(10.0)
    };
    container::Style {
        background: Some(Background::Color(if from_me {
            pal.bg_bubble_out
        } else {
            pal.bg_bubble_in
        })),
        border: Border {
            radius,
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn rail_badge_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(ACCENT_BRIGHT)),
        border: Border {
            color: pal.bg_rail,
            width: 1.5,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn unread_badge_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(ACCENT)),
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn avatar_circle_style(bg: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: radius.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn checkbox_style(theme: &Theme, selected: bool) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: if selected {
            Some(Background::Color(ACCENT))
        } else {
            None
        },
        border: Border {
            color: if selected { ACCENT } else { pal.text_muted },
            width: 1.5,
            radius: 11.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn rail_button_style(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if active {
        Some(Background::Color(pal.bg_chat_active))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(pal.bg_chat_hover))
    } else {
        None
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn icon_ghost_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(pal.bg_chat_active)),
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: pal.text_muted,
        border: Border {
            radius: 17.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn message_more_button_style(theme: &Theme, open: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if open || matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(pal.bg_chat_active))
    } else {
        None
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 13.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn accent_circle_button_style(radius: f32, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => ACCENT_BRIGHT,
        _ => ACCENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: radius.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn chip_style(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if active {
        pal.bg_chip_active
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        pal.bg_chat_active
    } else {
        pal.bg_surface
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: 16.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn chat_item_style(theme: &Theme, is_selected: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if is_selected {
        pal.bg_chat_active
    } else {
        match status {
            button::Status::Hovered | button::Status::Pressed => pal.bg_chat_hover,
            _ => pal.bg_sidebar,
        }
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: pal.text_primary,
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn menu_item_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(pal.bg_chat_active)),
        _ => None,
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn accent_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => ACCENT_BRIGHT,
        _ => ACCENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::BLACK,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn danger_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Color::from_rgb(0.98, 0.44, 0.50),
        _ => DANGER,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::BLACK,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn secondary_pill_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => pal.bg_chat_active,
        _ => pal.bg_surface,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: pal.text_primary,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn ghost_pill_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(pal.bg_chat_active)),
        _ => None,
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn disabled_pill_button_style(theme: &Theme, _status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    button::Style {
        background: Some(Background::Color(pal.bg_surface)),
        text_color: pal.text_subtle,
        border: Border {
            radius: 20.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn danger_outline_button_style(theme: &Theme, enabled: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if enabled && matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(Color::from_rgba(0.945, 0.361, 0.427, 0.14)))
    } else {
        Some(Background::Color(pal.bg_surface))
    };
    button::Style {
        background: bg,
        border: Border {
            color: if enabled { DANGER } else { pal.border_subtle },
            width: 1.0,
            radius: 20.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn borderless_input_style(theme: &Theme, _status: text_input::Status) -> text_input::Style {
    let pal = palette_for(theme);
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        icon: pal.text_muted,
        placeholder: pal.text_muted,
        value: pal.text_primary,
        selection: ACCENT,
    }
}

pub(super) fn pill_input_style(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let pal = palette_for(theme);
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT,
        _ => pal.border_subtle,
    };
    text_input::Style {
        background: Background::Color(pal.bg_surface),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 18.0.into(),
        },
        icon: pal.text_muted,
        placeholder: pal.text_muted,
        value: pal.text_primary,
        selection: ACCENT,
    }
}

pub(super) fn doc_badge_style(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn wa_green_circle_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Color::from_rgb(0.0, 0.74, 0.58),
        _ => WA_GREEN,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: 19.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn audio_speed_active_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Color::from_rgb(0.0, 0.74, 0.58),
        _ => WA_GREEN,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: 12.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn quick_reaction_button_style(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if active {
        Some(Background::Color(pal.bg_chip_active))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(pal.bg_chat_active))
    } else {
        None
    };
    button::Style {
        background: bg,
        border: Border {
            color: if active { WA_GREEN } else { Color::TRANSPARENT },
            width: if active { 1.0 } else { 0.0 },
            radius: 14.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn reaction_pill_button_style(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = if active {
        pal.bg_chip_active
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        pal.bg_chat_active
    } else {
        pal.bg_surface
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: if active { WA_GREEN } else { pal.border_subtle },
            width: 1.0,
            radius: 12.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn media_card_frame_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_surface)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn media_placeholder_bg_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_sidebar)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn transparent_sticker_placeholder_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.04))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
            width: 1.0,
            radius: 14.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn media_grid_cell_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_surface)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn media_badge_pill_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.74))),
        border: Border {
            radius: 10.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn video_slider_style(_theme: &Theme, status: slider::Status) -> slider::Style {
    let active_color = match status {
        slider::Status::Hovered | slider::Status::Dragged => Color::from_rgb(0.0, 0.75, 0.59),
        slider::Status::Active => WA_GREEN,
    };
    let handle_radius = match status {
        slider::Status::Dragged => 7.0,
        slider::Status::Hovered => 6.5,
        slider::Status::Active => 5.5,
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (
                Background::Color(active_color),
                Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.22)),
            ),
            width: 4.0,
            border: Border {
                radius: 2.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle {
                radius: handle_radius,
            },
            background: Background::Color(active_color),
            border_width: 1.5,
            border_color: Color::WHITE,
        },
    }
}

pub(super) fn media_circle_overlay_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.58))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.25),
            width: 1.5,
            radius: 32.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn media_play_circle_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = match status {
        button::Status::Hovered | button::Status::Pressed => 0.78,
        _ => 0.58,
    };
    button::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, alpha))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.3),
            width: 1.5,
            radius: 32.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn media_pill_overlay_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = match status {
        button::Status::Hovered | button::Status::Pressed => 0.85,
        _ => 0.68,
    };
    button::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, alpha))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.25),
            width: 1.0,
            radius: 16.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn history_pill_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let pal = palette_for(theme);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => pal.bg_chat_active,
        _ => pal.bg_date_pill,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 14.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn info_section_card_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_rail)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn shared_item_row_style(theme: &Theme) -> container::Style {
    let pal = palette_for(theme);
    container::Style {
        background: Some(Background::Color(pal.bg_sidebar)),
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn tick_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => {
            Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14)))
        }
        _ => None,
    };
    button::Style {
        background: bg,
        border: Border {
            radius: 6.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(super) fn view_avatar_with_status_ring<'a>(
    avatar_el: Element<'a, Message>,
    size: f32,
    ring: StatusRingState,
    bg_gap: Color,
) -> Element<'a, Message> {
    let (ring_color, ring_width) = match ring {
        StatusRingState::None => return avatar_el,
        StatusRingState::Unviewed => (ACCENT_BRIGHT, 2.5),
        StatusRingState::Viewed => (Color::from_rgb(0.420, 0.455, 0.482), 2.0),
    };
    let gap = 2.0;
    let inner_size = size + gap * 2.0;
    let outer_size = inner_size + ring_width * 2.0;
    let inner = container(avatar_el)
        .width(Length::Fixed(inner_size))
        .height(Length::Fixed(inner_size))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(bg_gap)),
            border: Border {
                radius: (inner_size / 2.0).into(),
                ..Default::default()
            },
            ..Default::default()
        });
    container(inner)
        .width(Length::Fixed(outer_size))
        .height(Length::Fixed(outer_size))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(ring_color)),
            border: Border {
                radius: (outer_size / 2.0).into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

pub(super) fn receipt_tick_icon<'a>(
    status: MessageReceiptStatus,
    size: f32,
    muted_color: Color,
) -> Element<'a, Message> {
    match status {
        MessageReceiptStatus::Pending => icons::icon(icons::CLOCK, size - 1.5, muted_color).into(),
        MessageReceiptStatus::Sent => icons::icon(icons::CHECK, (size - 1.0).max(12.0), muted_color).into(),
        MessageReceiptStatus::Delivered => {
            icons::icon(icons::DOUBLE_CHECK, size + 1.0, muted_color).into()
        }
        MessageReceiptStatus::Read | MessageReceiptStatus::Played => {
            icons::icon(icons::DOUBLE_CHECK, size + 1.0, RECEIPT_BLUE).into()
        }
    }
}

pub(super) fn view_info_tab_btn<'a>(label: String, active: bool, target: InfoTab) -> Element<'a, Message> {
    button(
        text(label)
            .size(11.0)
            .wrapping(text::Wrapping::None)
            .style(move |theme| {
                let pal = palette_for(theme);
                text::Style {
                    color: Some(if active { ACCENT_BRIGHT } else { pal.text_muted }),
                }
            }),
    )
    .on_press(Message::SetInfoTab(target))
    .padding([5, 8])
    .style(move |theme, status| chip_style(theme, active, status))
    .into()
}

pub(super) fn menu_action_item<'a>(
    svg_bytes: &'static [u8],
    label: &'static str,
    color: Color,
    msg: Message,
) -> Element<'a, Message> {
    button(
        row![
            icons::icon(svg_bytes, 16.0, color),
            text(label).size(13).color(color),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .on_press(msg)
    .padding([8, 12])
    .width(Length::Fill)
    .style(menu_item_style)
    .into()
}
