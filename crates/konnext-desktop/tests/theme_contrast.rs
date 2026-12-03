use konnext_desktop::theme::{NativeMetrics, ThemeTokens, wcag_contrast};
use konnext_platform::theme::{ColorMode, DesktopStyle};

#[test]
fn all_eight_native_palettes_meet_wcag_aa_contrast() {
    let styles = [
        DesktopStyle::GnomeAdwaita,
        DesktopStyle::KdeBreeze,
        DesktopStyle::WindowsFluent,
        DesktopStyle::MacOsHig,
    ];
    let modes = [ColorMode::Light, ColorMode::Dark];

    for style in styles {
        for mode in modes {
            let tokens = ThemeTokens::for_profile(style, mode, None, false);
            assert!(
                wcag_contrast(tokens.text_primary, tokens.window_bg) >= 4.5,
                "{style:?} {mode:?} text on window"
            );
            assert!(
                wcag_contrast(tokens.text_primary, tokens.card_bg) >= 4.5,
                "{style:?} {mode:?} text on card"
            );
            assert!(
                wcag_contrast(tokens.text_muted, tokens.window_bg) >= 4.5,
                "{style:?} {mode:?} muted on window"
            );
            assert!(
                wcag_contrast(tokens.primary_btn_text, tokens.primary_btn_bg) >= 4.5,
                "{style:?} {mode:?} button text"
            );
            assert!(
                wcag_contrast(tokens.danger, tokens.window_bg) >= 4.5,
                "{style:?} {mode:?} danger on window"
            );
        }
    }
}

#[test]
fn native_metrics_reflect_platform_conventions() {
    let kde = NativeMetrics::for_style(DesktopStyle::KdeBreeze);
    assert!((kde.card_radius - 4.0).abs() < f32::EPSILON);
    assert!(kde.primary_action_leading);

    let gnome = NativeMetrics::for_style(DesktopStyle::GnomeAdwaita);
    assert!((gnome.card_radius - 12.0).abs() < f32::EPSILON);

    let win = NativeMetrics::for_style(DesktopStyle::WindowsFluent);
    assert!((win.card_radius - 8.0).abs() < f32::EPSILON);

    let mac = NativeMetrics::for_style(DesktopStyle::MacOsHig);
    assert!((mac.card_radius - 10.0).abs() < f32::EPSILON);

    let opaque = ThemeTokens::for_profile(DesktopStyle::GnomeAdwaita, ColorMode::Dark, None, false);
    assert!((opaque.card_bg.a - 1.0).abs() < f32::EPSILON);

    let glass = ThemeTokens::for_profile(DesktopStyle::GnomeAdwaita, ColorMode::Dark, None, true);
    assert!(glass.card_bg.a < 1.0);
}
