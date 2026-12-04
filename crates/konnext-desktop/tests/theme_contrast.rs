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

#[test]
fn active_nav_text_and_qr_frame_meet_contrast_requirements() {
    use iced::widget::button;
    use iced::{Background, Color};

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
            let nav = tokens.nav_button_style(true, button::Status::Active);
            assert!(
                wcag_contrast(nav.text_color, tokens.sidebar_bg) >= 4.5,
                "{style:?} {mode:?} active nav text contrast"
            );

            let qr = tokens.qr_frame_style();
            let Some(Background::Color(qr_bg)) = qr.background else {
                panic!("QR frame must have solid paper background");
            };
            let qr_ink = Color::from_rgb8(0x11, 0x11, 0x11);
            assert!(
                wcag_contrast(qr_ink, qr_bg) >= 12.0,
                "{style:?} {mode:?} QR ink contrast"
            );
        }
    }
}

#[test]
fn sidebar_has_headroom_for_seven_locale_text_expansion() {
    use konnext_core::i18n::{Locale, TextKey, t};

    for style in [
        DesktopStyle::GnomeAdwaita,
        DesktopStyle::KdeBreeze,
        DesktopStyle::WindowsFluent,
        DesktopStyle::MacOsHig,
    ] {
        let metrics = NativeMetrics::for_style(style);
        assert!(
            metrics.sidebar_width >= 248.0,
            "{style:?} sidebar_width {} lacks +35% i18n headroom",
            metrics.sidebar_width
        );
    }

    for locale in Locale::ALL {
        for &key in TextKey::ALL {
            let label = t(locale, key);
            assert!(!label.is_empty(), "empty label {locale:?}::{key:?}");
        }
    }
}
