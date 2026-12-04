use iced::theme::Palette;
use iced::widget::{button, container};
use iced::{Background, Border, Color, Theme};
use konnext_platform::theme::{ColorMode, DesktopStyle, Rgb};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativeMetrics {
    pub card_radius: f32,
    pub control_radius: f32,
    pub border_width: f32,
    pub sidebar_width: f32,
    pub primary_action_leading: bool,
}

impl NativeMetrics {
    #[must_use]
    pub const fn for_style(style: DesktopStyle) -> Self {
        match style {
            DesktopStyle::GnomeAdwaita => Self {
                card_radius: 12.0,
                control_radius: 6.0,
                border_width: 1.0,
                sidebar_width: 264.0,
                primary_action_leading: false,
            },
            DesktopStyle::KdeBreeze => Self {
                card_radius: 4.0,
                control_radius: 4.0,
                border_width: 1.0,
                sidebar_width: 256.0,
                primary_action_leading: true,
            },
            DesktopStyle::WindowsFluent => Self {
                card_radius: 8.0,
                control_radius: 4.0,
                border_width: 1.0,
                sidebar_width: 252.0,
                primary_action_leading: true,
            },
            DesktopStyle::MacOsHig => Self {
                card_radius: 10.0,
                control_radius: 6.0,
                border_width: 1.0,
                sidebar_width: 252.0,
                primary_action_leading: false,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeTokens {
    pub style: DesktopStyle,
    pub mode: ColorMode,
    pub metrics: NativeMetrics,
    pub window_bg: Color,
    pub sidebar_bg: Color,
    pub card_bg: Color,
    pub border_color: Color,
    pub text_primary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub primary_btn_bg: Color,
    pub primary_btn_text: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
}

impl ThemeTokens {
    #[must_use]
    pub fn for_profile(
        style: DesktopStyle,
        mode: ColorMode,
        os_accent: Option<Rgb>,
        subtle_glass: bool,
    ) -> Self {
        let mut tokens = match mode {
            ColorMode::Light => Self::light_tokens(style),
            ColorMode::Dark => Self::dark_tokens(style),
        };

        if let Some(rgb) = os_accent {
            let custom = Color::from_rgb8(rgb.r, rgb.g, rgb.b);
            if wcag_contrast(custom, tokens.window_bg) >= 3.5 {
                tokens.accent = custom;
            }
            let c_white = wcag_contrast(Color::WHITE, custom);
            let c_black = wcag_contrast(Color::BLACK, custom);
            if c_white >= 4.5 || c_black >= 4.5 {
                tokens.primary_btn_bg = custom;
                tokens.primary_btn_text = if c_white >= c_black {
                    Color::WHITE
                } else {
                    Color::BLACK
                };
            }
        }

        if subtle_glass {
            tokens.sidebar_bg.a = 0.86;
            tokens.card_bg.a = 0.90;
        }

        tokens
    }

    fn light_tokens(style: DesktopStyle) -> Self {
        let mode = ColorMode::Light;
        let metrics = NativeMetrics::for_style(style);
        match style {
            DesktopStyle::GnomeAdwaita => Self {
                style,
                mode,
                metrics,
                window_bg: hex(0xfa_fa_fa),
                sidebar_bg: hex(0xf2_f2_f2),
                card_bg: hex(0xff_ff_ff),
                border_color: hex(0xdd_dd_df),
                text_primary: hex(0x1e_1e_1e),
                text_muted: hex(0x005e_5c64),
                accent: hex(0x1c_71_d8),
                primary_btn_bg: hex(0x1c_71_d8),
                primary_btn_text: hex(0xff_ff_ff),
                success: hex(0x1b_6b_43),
                warning: hex(0x8a_5a_00),
                danger: hex(0xc0_1c_28),
            },
            DesktopStyle::KdeBreeze => Self {
                style,
                mode,
                metrics,
                window_bg: hex(0xef_f0_f1),
                sidebar_bg: hex(0xe7_e8_ea),
                card_bg: hex(0xfc_fc_fc),
                border_color: hex(0xc7_cb_cf),
                text_primary: hex(0x23_26_29),
                text_muted: hex(0x5d_65_6b),
                accent: hex(0x1d_70_b8),
                primary_btn_bg: hex(0x1b_6b_9e),
                primary_btn_text: hex(0xff_ff_ff),
                success: hex(0x1b_6b_43),
                warning: hex(0x8a_5a_00),
                danger: hex(0xb3_24_33),
            },
            DesktopStyle::WindowsFluent => Self {
                style,
                mode,
                metrics,
                window_bg: hex(0xf3_f3_f3),
                sidebar_bg: hex(0xeb_eb_eb),
                card_bg: hex(0xff_ff_ff),
                border_color: hex(0xe0_e0_e0),
                text_primary: hex(0x1b_1b_1b),
                text_muted: hex(0x5c_5c_5c),
                accent: hex(0x00_5f_b8),
                primary_btn_bg: hex(0x00_67_c0),
                primary_btn_text: hex(0xff_ff_ff),
                success: hex(0x1b_6b_43),
                warning: hex(0x8a_5a_00),
                danger: hex(0xc4_2b_1c),
            },
            DesktopStyle::MacOsHig => Self {
                style,
                mode,
                metrics,
                window_bg: hex(0xf5_f5_f7),
                sidebar_bg: hex(0xec_ec_ef),
                card_bg: hex(0xff_ff_ff),
                border_color: hex(0xdd_dd_e1),
                text_primary: hex(0x1d_1d_1f),
                text_muted: hex(0x63_63_66),
                accent: hex(0x00_66_cc),
                primary_btn_bg: hex(0x00_66_cc),
                primary_btn_text: hex(0xff_ff_ff),
                success: hex(0x1b_6b_43),
                warning: hex(0x8a_5a_00),
                danger: hex(0xd7_00_15),
            },
        }
    }

    fn dark_tokens(style: DesktopStyle) -> Self {
        let mode = ColorMode::Dark;
        let metrics = NativeMetrics::for_style(style);
        match style {
            DesktopStyle::GnomeAdwaita => Self {
                style,
                mode,
                metrics,
                window_bg: hex(0x24_24_24),
                sidebar_bg: hex(0x2a_2a_2a),
                card_bg: hex(0x30_30_30),
                border_color: hex(0x45_45_45),
                text_primary: hex(0xff_ff_ff),
                text_muted: hex(0x9a_99_96),
                accent: hex(0x78_ae_ed),
                primary_btn_bg: hex(0x1c_71_d8),
                primary_btn_text: hex(0xff_ff_ff),
                success: hex(0x57_e3_89),
                warning: hex(0xf8_e4_5c),
                danger: hex(0xff_7b_63),
            },
            DesktopStyle::KdeBreeze => Self {
                style,
                mode,
                metrics,
                window_bg: hex(0x1b_1e_20),
                sidebar_bg: hex(0x1f_23_26),
                card_bg: hex(0x23_26_29),
                border_color: hex(0x3c_41_46),
                text_primary: hex(0xfc_fc_fc),
                text_muted: hex(0xa1_a9_b1),
                accent: hex(0x3d_ae_e9),
                primary_btn_bg: hex(0x3d_ae_e9),
                primary_btn_text: hex(0x1b_1e_20),
                success: hex(0x57_e3_89),
                warning: hex(0xf8_e4_5c),
                danger: hex(0xf4_43_36),
            },
            DesktopStyle::WindowsFluent => Self {
                style,
                mode,
                metrics,
                window_bg: hex(0x20_20_20),
                sidebar_bg: hex(0x25_25_25),
                card_bg: hex(0x2c_2c_2c),
                border_color: hex(0x3d_3d_3d),
                text_primary: hex(0xff_ff_ff),
                text_muted: hex(0xb4_b4_b4),
                accent: hex(0x60_cd_ff),
                primary_btn_bg: hex(0x60_cd_ff),
                primary_btn_text: hex(0x00_00_00),
                success: hex(0x57_e3_89),
                warning: hex(0xf8_e4_5c),
                danger: hex(0xff_99_a4),
            },
            DesktopStyle::MacOsHig => Self {
                style,
                mode,
                metrics,
                window_bg: hex(0x1e_1e_1e),
                sidebar_bg: hex(0x25_25_27),
                card_bg: hex(0x2c_2c_2e),
                border_color: hex(0x41_41_44),
                text_primary: hex(0xf5_f5_f7),
                text_muted: hex(0xa1_a1_a6),
                accent: hex(0x40_9c_ff),
                primary_btn_bg: hex(0x00_60_df),
                primary_btn_text: hex(0xff_ff_ff),
                success: hex(0x57_e3_89),
                warning: hex(0xf8_e4_5c),
                danger: hex(0xff_69_61),
            },
        }
    }

    #[must_use]
    pub fn to_iced_theme(&self) -> Theme {
        Theme::custom(
            format!("{:?}-{:?}", self.style, self.mode),
            Palette {
                background: self.window_bg,
                text: self.text_primary,
                primary: self.primary_btn_bg,
                success: self.success,
                warning: self.warning,
                danger: self.danger,
            },
        )
    }

    #[must_use]
    pub fn card_style(&self) -> container::Style {
        container::Style {
            background: Some(Background::Color(self.card_bg)),
            text_color: Some(self.text_primary),
            border: Border {
                color: self.border_color,
                width: self.metrics.border_width,
                radius: self.metrics.card_radius.into(),
            },
            ..Default::default()
        }
    }

    #[must_use]
    pub fn sidebar_style(&self) -> container::Style {
        container::Style {
            background: Some(Background::Color(self.sidebar_bg)),
            text_color: Some(self.text_primary),
            border: Border {
                color: self.border_color,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        }
    }

    #[must_use]
    pub fn nav_button_style(&self, active: bool, status: button::Status) -> button::Style {
        let active_alpha = match self.mode {
            ColorMode::Dark => 0.12,
            ColorMode::Light => 0.08,
        };
        let mut bg = if active {
            Color {
                a: active_alpha,
                ..self.text_primary
            }
        } else {
            Color::TRANSPARENT
        };
        if !active && matches!(status, button::Status::Hovered) {
            bg = Color {
                a: 0.06,
                ..self.text_primary
            };
        }
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: self.text_primary,
            border: Border {
                color: if active && self.style == DesktopStyle::KdeBreeze {
                    self.border_color
                } else {
                    Color::TRANSPARENT
                },
                width: if active && self.style == DesktopStyle::KdeBreeze {
                    1.0
                } else {
                    0.0
                },
                radius: self.metrics.control_radius.into(),
            },
            ..Default::default()
        }
    }

    #[must_use]
    pub fn qr_frame_style(&self) -> container::Style {
        container::Style {
            background: Some(Background::Color(Color::WHITE)),
            text_color: Some(Color::from_rgb8(0x11, 0x11, 0x11)),
            border: Border {
                color: hex(0xdd_dd_df),
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }

    #[must_use]
    pub fn primary_button_style(&self, status: button::Status) -> button::Style {
        let bg = match status {
            button::Status::Hovered | button::Status::Pressed => Color {
                a: 0.90,
                ..self.primary_btn_bg
            },
            button::Status::Disabled => Color {
                a: 0.45,
                ..self.primary_btn_bg
            },
            button::Status::Active => self.primary_btn_bg,
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: self.primary_btn_text,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: self.metrics.control_radius.into(),
            },
            ..Default::default()
        }
    }

    #[must_use]
    pub fn secondary_button_style(&self, status: button::Status) -> button::Style {
        let bg = match status {
            button::Status::Hovered | button::Status::Pressed => Color {
                a: 0.09,
                ..self.text_primary
            },
            _ => self.card_bg,
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: self.text_primary,
            border: Border {
                color: self.border_color,
                width: 1.0,
                radius: self.metrics.control_radius.into(),
            },
            ..Default::default()
        }
    }

    #[must_use]
    pub fn badge_style(&self, tint: Color) -> container::Style {
        container::Style {
            background: Some(Background::Color(Color { a: 0.14, ..tint })),
            text_color: Some(tint),
            border: Border {
                color: Color { a: 0.35, ..tint },
                width: 1.0,
                radius: 999.0.into(),
            },
            ..Default::default()
        }
    }
}

const fn hex(rgb: u32) -> Color {
    let r = ((rgb >> 16) & 0xFF) as u8;
    let g = ((rgb >> 8) & 0xFF) as u8;
    let b = (rgb & 0xFF) as u8;
    Color {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

#[must_use]
pub fn wcag_contrast(fg: Color, bg: Color) -> f32 {
    let l1 = rel_luminance(fg);
    let l2 = rel_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn rel_luminance(c: Color) -> f32 {
    fn lin(v: f32) -> f32 {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}
