// SPDX-License-Identifier: GPL-3.0-or-later

use iced::widget::{button, container, text_input};
use iced::{Border, Color, Theme};
use secopy_core::ThemeMode;

use crate::ui::icons::IconTone;
use crate::ui::system_theme;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_base: Color,
    pub bg_surface: Color,
    pub bg_elevated: Color,
    pub bg_card: Color,
    pub bg_card_hover: Color,
    pub bg_card_selected: Color,
    pub border: Color,
    pub border_subtle: Color,
    pub border_accent: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub danger: Color,
    pub warning: Color,
    pub info: Color,
    pub purple: Color,
}

#[must_use]
pub fn palette(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => dark_palette(),
        ThemeMode::Light => light_palette(),
        ThemeMode::System => {
            let sys = system_theme::current();
            let mut base = if sys.is_dark {
                dark_palette()
            } else {
                light_palette()
            };
            apply_accent_override(&mut base, sys.accent_rgb, sys.is_dark);
            base
        }
    }
}

fn dark_palette() -> Palette {
    Palette {
        bg_base: Color::from_rgb8(0x0D, 0x11, 0x17),
        bg_surface: Color::from_rgb8(0x15, 0x1B, 0x24),
        bg_elevated: Color::from_rgb8(0x1C, 0x24, 0x31),
        bg_card: Color::from_rgb8(0x14, 0x1A, 0x23),
        bg_card_hover: Color::from_rgb8(0x19, 0x21, 0x2D),
        bg_card_selected: Color::from_rgb8(0x12, 0x2B, 0x2C),
        border: Color::from_rgba8(0x94, 0xA3, 0xB8, 0.22),
        border_subtle: Color::from_rgba8(0x94, 0xA3, 0xB8, 0.11),
        border_accent: Color::from_rgba8(0x10, 0xB9, 0x81, 0.72),
        text_primary: Color::from_rgb8(0xF1, 0xF5, 0xF9),
        text_secondary: Color::from_rgb8(0xCB, 0xD5, 0xE1),
        text_muted: Color::from_rgb8(0x8B, 0x99, 0xAE),
        accent: Color::from_rgb8(0x10, 0xB9, 0x81),
        accent_soft: Color::from_rgba8(0x10, 0xB9, 0x81, 0.16),
        danger: Color::from_rgb8(0xF8, 0x71, 0x71),
        warning: Color::from_rgb8(0xFB, 0xBF, 0x24),
        info: Color::from_rgb8(0x38, 0xBD, 0xF8),
        purple: Color::from_rgb8(0xA7, 0x8B, 0xFA),
    }
}

fn light_palette() -> Palette {
    Palette {
        bg_base: Color::from_rgb8(0xF5, 0xF7, 0xFA),
        bg_surface: Color::from_rgb8(0xFF, 0xFF, 0xFF),
        bg_elevated: Color::from_rgb8(0xED, 0xF1, 0xF7),
        bg_card: Color::from_rgb8(0xFF, 0xFF, 0xFF),
        bg_card_hover: Color::from_rgb8(0xF8, 0xFA, 0xFC),
        bg_card_selected: Color::from_rgb8(0xEC, 0xFD, 0xF5),
        border: Color::from_rgba8(0x0F, 0x17, 0x2A, 0.14),
        border_subtle: Color::from_rgba8(0x0F, 0x17, 0x2A, 0.08),
        border_accent: Color::from_rgba8(0x05, 0x96, 0x69, 0.75),
        text_primary: Color::from_rgb8(0x0F, 0x17, 0x2A),
        text_secondary: Color::from_rgb8(0x33, 0x41, 0x55),
        text_muted: Color::from_rgb8(0x64, 0x74, 0x8B),
        accent: Color::from_rgb8(0x05, 0x96, 0x69),
        accent_soft: Color::from_rgba8(0x05, 0x96, 0x69, 0.13),
        danger: Color::from_rgb8(0xDC, 0x26, 0x26),
        warning: Color::from_rgb8(0xD9, 0x77, 0x06),
        info: Color::from_rgb8(0x02, 0x84, 0xC7),
        purple: Color::from_rgb8(0x7C, 0x3A, 0xED),
    }
}

fn apply_accent_override(p: &mut Palette, (r, g, b): (u8, u8, u8), is_dark: bool) {
    let mut rf = f32::from(r) / 255.0;
    let mut gf = f32::from(g) / 255.0;
    let mut bf = f32::from(b) / 255.0;

    // Ensure crisp contrast on dark/light surfaces if the OS accent is very dark or very bright.
    let luma = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;
    if is_dark && luma < 0.36 {
        let lift = ((0.36 - luma) * 0.75).min(0.28);
        rf = (rf + (1.0 - rf) * lift).min(1.0);
        gf = (gf + (1.0 - gf) * lift).min(1.0);
        bf = (bf + (1.0 - bf) * lift).min(1.0);
    } else if !is_dark && luma > 0.65 {
        let shade = 0.80;
        rf *= shade;
        gf *= shade;
        bf *= shade;
    }

    let accent = Color::from_rgb(rf, gf, bf);
    let mix = |base: Color, t: f32| {
        Color::from_rgb(
            base.r + (accent.r - base.r) * t,
            base.g + (accent.g - base.g) * t,
            base.b + (accent.b - base.b) * t,
        )
    };

    p.accent = accent;
    p.accent_soft = Color::from_rgba(rf, gf, bf, if is_dark { 0.17 } else { 0.13 });
    p.border_accent = Color::from_rgba(rf, gf, bf, if is_dark { 0.74 } else { 0.76 });
    p.bg_card_selected = mix(p.bg_card, if is_dark { 0.16 } else { 0.10 });
}

#[must_use]
pub fn iced_theme(mode: ThemeMode) -> Theme {
    match mode {
        ThemeMode::Dark => Theme::Dark,
        ThemeMode::Light => Theme::Light,
        ThemeMode::System => {
            if system_theme::current().is_dark {
                Theme::Dark
            } else {
                Theme::Light
            }
        }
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

pub fn popup_shell(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.bg_surface.into()),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

pub fn popup_row_button(
    mode: ThemeMode,
    selected: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(
                if selected {
                    p.bg_elevated
                } else if hovered {
                    p.bg_card_hover
                } else {
                    Color::TRANSPARENT
                }
                .into(),
            ),
            text_color: p.text_primary,
            border: Border {
                color: if selected {
                    p.border
                } else {
                    Color::TRANSPARENT
                },
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn popup_tab_pill(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.bg_elevated.into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 999.0.into(),
        },
        text_color: Some(p.text_secondary),
        ..Default::default()
    }
}

pub fn surface_container(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.bg_surface.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..Default::default()
    }
}

pub fn search_box_container(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.bg_surface.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..Default::default()
    }
}

pub fn tooltip_container(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.bg_elevated.into()),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: 7.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn card_button(
    mode: ThemeMode,
    selected: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(
                if selected {
                    p.bg_card_selected
                } else if hovered {
                    p.bg_card_hover
                } else {
                    p.bg_card
                }
                .into(),
            ),
            text_color: p.text_primary,
            border: Border {
                color: if selected {
                    p.border_accent
                } else if hovered {
                    p.border
                } else {
                    p.border_subtle
                },
                width: if selected { 1.25 } else { 1.0 },
                radius: 11.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn pill_badge(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Color { a: 0.14, ..color }.into()),
        border: Border {
            color: Color { a: 0.35, ..color },
            width: 1.0,
            radius: 999.0.into(),
        },
        text_color: Some(color),
        ..Default::default()
    }
}

pub fn keycap_badge(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.bg_elevated.into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 5.0.into(),
        },
        text_color: Some(p.text_secondary),
        ..Default::default()
    }
}

pub fn icon_button(
    mode: ThemeMode,
    tone: IconTone,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        let pressed = matches!(status, button::Status::Pressed);

        let (bg, border_color) = match tone {
            IconTone::Ghost => (
                if pressed || hovered {
                    Some(p.bg_elevated.into())
                } else {
                    None
                },
                if hovered {
                    p.border_subtle
                } else {
                    Color::TRANSPARENT
                },
            ),
            IconTone::Active => (
                Some(
                    if hovered {
                        Color {
                            a: 0.24,
                            ..p.accent
                        }
                    } else {
                        p.accent_soft
                    }
                    .into(),
                ),
                Color {
                    a: 0.38,
                    ..p.accent
                },
            ),
            IconTone::Accent => (
                Some(
                    if hovered {
                        Color { a: 0.9, ..p.accent }
                    } else {
                        p.accent
                    }
                    .into(),
                ),
                p.accent,
            ),
            IconTone::Warning => (
                Some(
                    Color {
                        a: if hovered { 0.24 } else { 0.14 },
                        ..p.warning
                    }
                    .into(),
                ),
                Color {
                    a: 0.4,
                    ..p.warning
                },
            ),
            IconTone::Danger => (
                Some(
                    Color {
                        a: if hovered { 0.22 } else { 0.0 },
                        ..p.danger
                    }
                    .into(),
                ),
                if hovered {
                    Color {
                        a: 0.45,
                        ..p.danger
                    }
                } else {
                    Color::TRANSPARENT
                },
            ),
        };

        button::Style {
            background: bg,
            text_color: p.text_primary,
            border: Border {
                color: border_color,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn tab_pill(mode: ThemeMode, active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(
                if active {
                    p.accent_soft
                } else if hovered {
                    p.bg_elevated
                } else {
                    Color::TRANSPARENT
                }
                .into(),
            ),
            text_color: if active {
                p.accent
            } else if hovered {
                p.text_primary
            } else {
                p.text_muted
            },
            border: Border {
                color: if active {
                    Color {
                        a: 0.42,
                        ..p.accent
                    }
                } else {
                    Color::TRANSPARENT
                },
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn tag_chip(mode: ThemeMode, active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(
                if active {
                    Color {
                        a: 0.24,
                        ..p.purple
                    }
                } else if hovered {
                    Color {
                        a: 0.16,
                        ..p.purple
                    }
                } else {
                    Color {
                        a: 0.09,
                        ..p.purple
                    }
                }
                .into(),
            ),
            text_color: p.purple,
            border: Border {
                color: if active {
                    Color {
                        a: 0.65,
                        ..p.purple
                    }
                } else {
                    Color {
                        a: 0.25,
                        ..p.purple
                    }
                },
                width: 1.0,
                radius: 999.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn borderless_input(
    mode: ThemeMode,
) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    let p = palette(mode);
    move |_, _| text_input::Style {
        background: Color::TRANSPARENT.into(),
        border: Border::default(),
        icon: p.text_muted,
        placeholder: p.text_muted,
        value: p.text_primary,
        selection: p.accent_soft,
    }
}

pub fn modern_input(mode: ThemeMode) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    let p = palette(mode);
    move |_, status| {
        let focused = matches!(status, text_input::Status::Focused);
        text_input::Style {
            background: p.bg_base.into(),
            border: Border {
                color: if focused { p.border_accent } else { p.border },
                width: 1.0,
                radius: 8.0.into(),
            },
            icon: p.text_muted,
            placeholder: p.text_muted,
            value: p.text_primary,
            selection: p.accent_soft,
        }
    }
}

pub fn setting_toggle_chip(
    mode: ThemeMode,
    active: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(mode);
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(
                if active {
                    if hovered {
                        Color {
                            a: 0.22,
                            ..p.accent
                        }
                    } else {
                        p.accent_soft
                    }
                } else if hovered {
                    p.bg_elevated
                } else {
                    p.bg_base
                }
                .into(),
            ),
            text_color: if active { p.accent } else { p.text_secondary },
            border: Border {
                color: if active {
                    Color {
                        a: 0.45,
                        ..p.accent
                    }
                } else {
                    p.border
                },
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn section_divider(mode: ThemeMode) -> impl Fn(&Theme) -> container::Style {
    let p = palette(mode);
    move |_| container::Style {
        background: Some(p.border_subtle.into()),
        ..Default::default()
    }
}
