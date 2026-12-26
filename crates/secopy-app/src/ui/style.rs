// SPDX-License-Identifier: GPL-3.0-or-later

use iced::widget::{button, container};
use iced::{Border, Color, Theme};
use secopy_core::ThemeMode;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_base: Color,
    pub bg_surface: Color,
    pub bg_card: Color,
    pub bg_card_selected: Color,
    pub border: Color,
    pub border_accent: Color,
    pub text_primary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub danger: Color,
    pub warning: Color,
}

#[must_use]
pub fn palette(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => Palette {
            bg_base: Color::from_rgb8(0x0F, 0x17, 0x2A),
            bg_surface: Color::from_rgb8(0x1E, 0x29, 0x3B),
            bg_card: Color::from_rgb8(0x16, 0x21, 0x34),
            bg_card_selected: Color::from_rgb8(0x13, 0x38, 0x3B),
            border: Color::from_rgb8(0x33, 0x41, 0x55),
            border_accent: Color::from_rgb8(0x10, 0xB9, 0x81),
            text_primary: Color::from_rgb8(0xF8, 0xFA, 0xFC),
            text_muted: Color::from_rgb8(0x94, 0xA3, 0xB8),
            accent: Color::from_rgb8(0x10, 0xB9, 0x81),
            danger: Color::from_rgb8(0xEF, 0x44, 0x44),
            warning: Color::from_rgb8(0xF5, 0x9E, 0x0B),
        },
        ThemeMode::Light => Palette {
            bg_base: Color::from_rgb8(0xF8, 0xFA, 0xFC),
            bg_surface: Color::from_rgb8(0xFF, 0xFF, 0xFF),
            bg_card: Color::from_rgb8(0xFF, 0xFF, 0xFF),
            bg_card_selected: Color::from_rgb8(0xEC, 0xFD, 0xF5),
            border: Color::from_rgb8(0xCB, 0xD5, 0xE1),
            border_accent: Color::from_rgb8(0x05, 0x96, 0x69),
            text_primary: Color::from_rgb8(0x0F, 0x17, 0x2A),
            text_muted: Color::from_rgb8(0x64, 0x74, 0x8B),
            accent: Color::from_rgb8(0x05, 0x96, 0x69),
            danger: Color::from_rgb8(0xDC, 0x26, 0x26),
            warning: Color::from_rgb8(0xD9, 0x77, 0x06),
        },
    }
}

#[must_use]
pub fn iced_theme(mode: ThemeMode) -> Theme {
    match mode {
        ThemeMode::Dark => Theme::Dark,
        ThemeMode::Light => Theme::Light,
    }
}

pub fn surface_container(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.bg_surface.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn root_container(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.bg_base.into()),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn card_container(mode: ThemeMode, selected: bool) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(
            if selected {
                p.bg_card_selected
            } else {
                p.bg_card
            }
            .into(),
        ),
        border: Border {
            color: if selected { p.border_accent } else { p.border },
            width: if selected { 1.5 } else { 1.0 },
            radius: 8.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn badge_container(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Color { a: 0.16, ..color }.into()),
        border: Border {
            color: Color { a: 0.5, ..color },
            width: 1.0,
            radius: 5.0.into(),
        },
        text_color: Some(color),
        ..Default::default()
    }
}

pub fn tab_button(
    mode: ThemeMode,
    active: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(
                if active {
                    p.accent
                } else if hovered {
                    p.bg_card_selected
                } else {
                    p.bg_surface
                }
                .into(),
            ),
            text_color: if active { Color::WHITE } else { p.text_primary },
            border: Border {
                color: if active { p.accent } else { p.border },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn subtle_button(mode: ThemeMode) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(
                if hovered {
                    p.bg_card_selected
                } else {
                    p.bg_surface
                }
                .into(),
            ),
            text_color: p.text_primary,
            border: Border {
                color: if hovered { p.border_accent } else { p.border },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn danger_button(mode: ThemeMode) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(
                if hovered {
                    p.danger
                } else {
                    Color {
                        a: 0.14,
                        ..p.danger
                    }
                }
                .into(),
            ),
            text_color: if hovered { Color::WHITE } else { p.danger },
            border: Border {
                color: p.danger,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }
}
