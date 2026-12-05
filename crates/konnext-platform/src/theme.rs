#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopStyle {
    GnomeAdwaita,
    KdeBreeze,
    WindowsFluent,
    MacOsHig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectedTheme {
    pub style: DesktopStyle,
    pub mode: ColorMode,
    pub accent: Option<Rgb>,
}

#[must_use]
pub fn parse_kdeglobals(ini: &str) -> Option<(ColorMode, Option<Rgb>)> {
    let mut section = "";
    let mut window_bg: Option<Rgb> = None;
    let mut selection_bg: Option<Rgb> = None;
    let mut accent_color: Option<Rgb> = None;

    for raw_line in ini.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = &line[1..line.len() - 1];
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match (section, key) {
            ("Colors:Window", "BackgroundNormal") => window_bg = parse_rgb_csv(val),
            ("Colors:Selection", "BackgroundNormal") => selection_bg = parse_rgb_csv(val),
            ("General", "AccentColor") => accent_color = parse_rgb_csv(val),
            _ => {}
        }
    }

    let bg = window_bg?;
    let luma = (u32::from(bg.r) * 299 + u32::from(bg.g) * 587 + u32::from(bg.b) * 114) / 1000;
    let mode = if luma < 128 {
        ColorMode::Dark
    } else {
        ColorMode::Light
    };
    Some((mode, accent_color.or(selection_bg)))
}

fn parse_rgb_csv(s: &str) -> Option<Rgb> {
    let mut parts = s.split(',').map(|p| p.trim().parse::<u8>().ok());
    let r = parts.next()??;
    let g = parts.next()??;
    let b = parts.next()??;
    Some(Rgb { r, g, b })
}

#[cfg_attr(not(target_os = "linux"), allow(clippy::unused_async))]
pub async fn detect_desktop_theme() -> DetectedTheme {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    let fallback_mode = match dark_light::detect() {
        Ok(dark_light::Mode::Dark) => ColorMode::Dark,
        _ => ColorMode::Light,
    };

    #[cfg(target_os = "linux")]
    {
        detect_linux_theme(fallback_mode).await
    }

    #[cfg(target_os = "windows")]
    {
        DetectedTheme {
            style: DesktopStyle::WindowsFluent,
            mode: fallback_mode,
            accent: detect_windows_accent(),
        }
    }

    #[cfg(target_os = "macos")]
    {
        DetectedTheme {
            style: DesktopStyle::MacOsHig,
            mode: fallback_mode,
            accent: None,
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        DetectedTheme {
            style: DesktopStyle::GnomeAdwaita,
            mode: ColorMode::Light,
            accent: None,
        }
    }
}

#[cfg(target_os = "linux")]
async fn detect_linux_theme(fallback_mode: ColorMode) -> DetectedTheme {
    use ashpd::desktop::settings::{ColorScheme, Settings};

    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_uppercase();
    let style = if desktop.contains("KDE") {
        DesktopStyle::KdeBreeze
    } else {
        DesktopStyle::GnomeAdwaita
    };

    if style == DesktopStyle::KdeBreeze
        && let Ok(home) = std::env::var("HOME")
        && let Ok(ini) =
            std::fs::read_to_string(std::path::Path::new(&home).join(".config/kdeglobals"))
        && let Some((mode, accent)) = parse_kdeglobals(&ini)
    {
        return DetectedTheme {
            style,
            mode,
            accent,
        };
    }

    if let Ok(settings) = Settings::new().await {
        let mode = match settings.color_scheme().await {
            Ok(ColorScheme::PreferDark) => ColorMode::Dark,
            Ok(ColorScheme::PreferLight) => ColorMode::Light,
            _ => fallback_mode,
        };
        let accent = settings.accent_color().await.ok().map(|c| Rgb {
            r: f64_unit_to_u8(c.red()),
            g: f64_unit_to_u8(c.green()),
            b: f64_unit_to_u8(c.blue()),
        });
        return DetectedTheme {
            style,
            mode,
            accent,
        };
    }

    DetectedTheme {
        style,
        mode: fallback_mode,
        accent: None,
    }
}

#[cfg(target_os = "linux")]
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn f64_unit_to_u8(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(target_os = "windows")]
fn detect_windows_accent() -> Option<Rgb> {
    use windows::UI::ViewManagement::{UIColorType, UISettings};
    let settings = UISettings::new().ok()?;
    let c = settings.GetColorValue(UIColorType::Accent).ok()?;
    Some(Rgb {
        r: c.R,
        g: c.G,
        b: c.B,
    })
}
