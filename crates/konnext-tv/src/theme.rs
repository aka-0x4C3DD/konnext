#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TvThemeTokens {
    pub window_bg: [u8; 3],
    pub rail_bg: [u8; 3],
    pub card_bg: [u8; 3],
    pub card_focused_bg: [u8; 3],
    pub border_color: [u8; 3],
    pub focus_ring: [u8; 3],
    pub text_primary: [u8; 3],
    pub text_muted: [u8; 3],
    pub accent: [u8; 3],
    pub primary_btn_bg: [u8; 3],
    pub primary_btn_text: [u8; 3],
    pub success: [u8; 3],
    pub warning: [u8; 3],
    pub danger: [u8; 3],
}

pub const TV_TOKENS: TvThemeTokens = TvThemeTokens {
    window_bg: [0x0E, 0x10, 0x15],
    rail_bg: [0x15, 0x18, 0x21],
    card_bg: [0x1A, 0x1E, 0x28],
    card_focused_bg: [0x23, 0x29, 0x38],
    border_color: [0x32, 0x39, 0x4A],
    focus_ring: [0x7C, 0xD4, 0xFF],
    text_primary: [0xF4, 0xF6, 0xFB],
    text_muted: [0xB8, 0xC0, 0xD0],
    accent: [0x7C, 0xD4, 0xFF],
    primary_btn_bg: [0x7C, 0xD4, 0xFF],
    primary_btn_text: [0x06, 0x1E, 0x34],
    success: [0x69, 0xF0, 0xAE],
    warning: [0xFF, 0xE5, 0x7F],
    danger: [0xFF, 0x8A, 0x80],
};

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
