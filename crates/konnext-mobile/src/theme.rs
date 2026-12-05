use crate::model::MobileThemeStyle;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MobileThemeTokens {
    pub style: MobileThemeStyle,
    pub dark: bool,
    pub window_bg: [u8; 3],
    pub chrome_bg: [u8; 3],
    pub card_bg: [u8; 3],
    pub card_alpha: f32,
    pub surface_alt: [u8; 3],
    pub border_color: [u8; 3],
    pub text_primary: [u8; 3],
    pub text_muted: [u8; 3],
    pub accent: [u8; 3],
    pub primary_btn_bg: [u8; 3],
    pub primary_btn_text: [u8; 3],
    pub nav_active_bg: [u8; 3],
    pub success: [u8; 3],
    pub warning: [u8; 3],
    pub danger: [u8; 3],
}

impl MobileThemeTokens {
    #[must_use]
    pub const fn for_profile(style: MobileThemeStyle, dark: bool) -> Self {
        match (style, dark) {
            (MobileThemeStyle::Material3, false) => Self {
                style,
                dark,
                window_bg: [0xF8, 0xF9, 0xFF],
                chrome_bg: [0xEE, 0xF2, 0xFA],
                card_bg: [0xFF, 0xFF, 0xFF],
                card_alpha: 1.0,
                surface_alt: [0xEE, 0xF2, 0xF9],
                border_color: [0xD4, 0xDA, 0xE6],
                text_primary: [0x19, 0x1C, 0x20],
                text_muted: [0x53, 0x58, 0x62],
                accent: [0x18, 0x5A, 0xBC],
                primary_btn_bg: [0x18, 0x5A, 0xBC],
                primary_btn_text: [0xFF, 0xFF, 0xFF],
                nav_active_bg: [0xD3, 0xE3, 0xFD],
                success: [0x1B, 0x6B, 0x43],
                warning: [0x8A, 0x5A, 0x00],
                danger: [0xB3, 0x26, 0x1E],
            },
            (MobileThemeStyle::Material3, true) => Self {
                style,
                dark,
                window_bg: [0x11, 0x13, 0x18],
                chrome_bg: [0x17, 0x1A, 0x21],
                card_bg: [0x1C, 0x1F, 0x26],
                card_alpha: 1.0,
                surface_alt: [0x24, 0x28, 0x32],
                border_color: [0x32, 0x37, 0x44],
                text_primary: [0xE6, 0xE8, 0xEE],
                text_muted: [0xB3, 0xB8, 0xC4],
                accent: [0x8A, 0xB4, 0xF8],
                primary_btn_bg: [0x8A, 0xB4, 0xF8],
                primary_btn_text: [0x06, 0x2E, 0x6F],
                nav_active_bg: [0x28, 0x35, 0x4A],
                success: [0x6D, 0xD5, 0x8C],
                warning: [0xF8, 0xE4, 0x5C],
                danger: [0xF2, 0xB8, 0xB5],
            },
            (MobileThemeStyle::Cupertino, false) => Self {
                style,
                dark,
                window_bg: [0xF2, 0xF2, 0xF7],
                chrome_bg: [0xF9, 0xF9, 0xFB],
                card_bg: [0xFF, 0xFF, 0xFF],
                card_alpha: 0.92,
                surface_alt: [0xE9, 0xE9, 0xEF],
                border_color: [0xC6, 0xC6, 0xCC],
                text_primary: [0x1C, 0x1C, 0x1E],
                text_muted: [0x59, 0x59, 0x5E],
                accent: [0x00, 0x5E, 0xC4],
                primary_btn_bg: [0x00, 0x5E, 0xC4],
                primary_btn_text: [0xFF, 0xFF, 0xFF],
                nav_active_bg: [0xDC, 0xE8, 0xFA],
                success: [0x17, 0x6B, 0x38],
                warning: [0x8A, 0x53, 0x00],
                danger: [0xC7, 0x00, 0x16],
            },
            (MobileThemeStyle::Cupertino, true) => Self {
                style,
                dark,
                window_bg: [0x0D, 0x0D, 0x0F],
                chrome_bg: [0x16, 0x16, 0x18],
                card_bg: [0x1C, 0x1C, 0x1E],
                card_alpha: 0.92,
                surface_alt: [0x2C, 0x2C, 0x2E],
                border_color: [0x38, 0x38, 0x3C],
                text_primary: [0xF5, 0xF5, 0xF7],
                text_muted: [0xAE, 0xAE, 0xB2],
                accent: [0x60, 0xAF, 0xFF],
                primary_btn_bg: [0x00, 0x60, 0xDF],
                primary_btn_text: [0xFF, 0xFF, 0xFF],
                nav_active_bg: [0x1E, 0x33, 0x4D],
                success: [0x57, 0xE3, 0x89],
                warning: [0xFF, 0xD6, 0x0A],
                danger: [0xFF, 0x69, 0x61],
            },
        }
    }

    #[must_use]
    pub fn card_bg_effective(self) -> [u8; 3] {
        blend_over(self.card_bg, self.window_bg, self.card_alpha)
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn blend_over(fg: [u8; 3], bg: [u8; 3], alpha: f32) -> [u8; 3] {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |f: u8, b: u8| -> u8 {
        (f32::from(f) * a + f32::from(b) * (1.0 - a))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [mix(fg[0], bg[0]), mix(fg[1], bg[1]), mix(fg[2], bg[2])]
}

#[must_use]
pub fn wcag_contrast(fg: [u8; 3], bg: [u8; 3]) -> f32 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn relative_luminance(rgb: [u8; 3]) -> f32 {
    fn channel(v: u8) -> f32 {
        let s = f32::from(v) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}
