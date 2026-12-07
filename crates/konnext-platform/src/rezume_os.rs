//! OS-level `ReZume` handoff candidate probing (`Window Chooser`, `MPRIS2`/`D-Bus` browser &
//! `YouTube` playback timestamps, X11 `_NET_CLIENT_LIST` / `_NET_ACTIVE_WINDOW`, Win32 window
//! enumeration / `GetForegroundWindow`, and `macOS` `CGWindow`), plus safe `http`/`https` URL
//! validation and argv-only launcher.

use std::collections::HashSet;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::process::{Command, Stdio};

use konnext_proto::phase4::MAX_REZUME_URL_BYTES;
use konnext_proto::screen::{MAX_NAME_BYTES, MAX_TITLE_BYTES};

use crate::app_windows::{list_windows, truncate_utf8};
use crate::error::PlatformError;

/// Maximum number of active handoff candidates returned by a single probe.
pub const MAX_REZUME_CANDIDATES: usize = 64;

/// A validated `http://` or `https://` handoff URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedReZumeUrl {
    pub url: String,
    pub is_https: bool,
}

/// Top-level window surfaced to the `ReZume` Window Chooser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowChooserEntry {
    pub window_id: u64,
    pub app_name: String,
    pub title: String,
    pub monitor_id: u32,
    pub is_foreground: bool,
}

/// Specific `ReZume` handoff candidate kind discovered on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffCandidateKind {
    BrowserTab {
        url: String,
    },
    YouTubeVideo {
        url: String,
        position_secs: u32,
    },
    Document {
        title: String,
        path_hint: Option<String>,
    },
}

/// Discovered `ReZume` handoff candidate from OS windows or `MPRIS2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffCandidate {
    pub kind: HandoffCandidateKind,
    pub app_name: String,
    pub title: String,
    pub window_id: Option<u64>,
}

/// Result of probing active `ReZume` candidates and Window Chooser entries on the host OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReZumeOsProbe {
    pub supported: bool,
    pub backend: &'static str,
    pub windows: Vec<WindowChooserEntry>,
    pub candidates: Vec<HandoffCandidate>,
    pub detail: String,
}

fn rezume_err(msg: impl Into<String>) -> PlatformError {
    PlatformError::DisplayKvm(format!("rezume: {}", msg.into()))
}

/// Validate a handoff URL strictly allowing bounded `http://` and `https://` URLs with no
/// whitespace, control characters, backslashes, or embedded userinfo (`user:pass@`).
pub fn validate_http_handoff_url(url: &str) -> Result<ValidatedReZumeUrl, PlatformError> {
    if url.is_empty()
        || url.len() > MAX_REZUME_URL_BYTES
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(rezume_err(
            "handoff URL is empty, oversized, or contains forbidden characters",
        ));
    }

    let (is_https, rest) = if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        (true, &url[8..])
    } else if url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://") {
        (false, &url[7..])
    } else {
        return Err(rezume_err(
            "handoff URL scheme must be http:// or https:// (javascript/file/data URIs rejected)",
        ));
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(rezume_err(
            "handoff URL authority must be non-empty and must not contain userinfo",
        ));
    }

    let host_part = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((ipv6_host, tail)) = after_bracket.split_once(']') else {
            return Err(rezume_err("malformed IPv6 host in handoff URL"));
        };
        if ipv6_host.is_empty() {
            return Err(rezume_err("empty IPv6 host in handoff URL"));
        }
        if let Some(port_part) = tail.strip_prefix(':') {
            if port_part.is_empty() || port_part.parse::<u16>().is_err() {
                return Err(rezume_err("invalid port in handoff URL"));
            }
        } else if !tail.is_empty() {
            return Err(rezume_err("invalid IPv6 authority suffix in handoff URL"));
        }
        ipv6_host
    } else {
        let (host, port_opt) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if let Some(port_str) = port_opt
            && (port_str.is_empty() || port_str.parse::<u16>().is_err())
        {
            return Err(rezume_err("invalid port in handoff URL"));
        }
        host
    };

    if host_part.is_empty() || host_part.starts_with('.') || host_part.ends_with('.') {
        return Err(rezume_err("handoff URL host is invalid"));
    }

    Ok(ValidatedReZumeUrl {
        url: url.to_string(),
        is_https,
    })
}

fn extract_host_lowercase(url: &str) -> Option<String> {
    let rest = if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        &url[8..]
    } else if url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://") {
        &url[7..]
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = if let Some(after) = authority.strip_prefix('[') {
        after.split(']').next()?
    } else {
        authority.split(':').next()?
    };
    Some(host.to_ascii_lowercase())
}

/// Return `true` when `url` is a validated `http`/`https` `YouTube` URL.
#[must_use]
pub fn is_youtube_url(url: &str) -> bool {
    if validate_http_handoff_url(url).is_err() {
        return false;
    }
    let Some(host) = extract_host_lowercase(url) else {
        return false;
    };
    matches!(
        host.as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be"
    )
}

/// Build a safe `YouTube` handoff URL normalized with `t=<position_secs>`.
pub fn build_youtube_timestamp_url(url: &str, position_secs: u32) -> Result<String, PlatformError> {
    let validated = validate_http_handoff_url(url)?;
    if !is_youtube_url(&validated.url) {
        return Err(rezume_err("URL host is not a recognized YouTube domain"));
    }

    let (without_frag, frag_opt) = match validated.url.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (validated.url.as_str(), None),
    };
    let (base, query_opt) = match without_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (without_frag, None),
    };

    let mut params: Vec<String> = query_opt
        .into_iter()
        .flat_map(|q| q.split('&'))
        .filter(|kv| {
            !kv.is_empty()
                && !kv.starts_with("t=")
                && !kv.eq_ignore_ascii_case("t")
                && !kv.starts_with("time_continue=")
        })
        .map(ToOwned::to_owned)
        .collect();
    params.push(format!("t={position_secs}"));

    let mut rebuilt = format!("{base}?{}", params.join("&"));
    if let Some(frag) = frag_opt
        && !frag.is_empty()
    {
        rebuilt.push('#');
        rebuilt.push_str(frag);
    }
    validate_http_handoff_url(&rebuilt)?;
    Ok(rebuilt)
}

/// Extract a [`HandoffCandidate`] from `MPRIS2` player metadata (`xesam:url`, `xesam:title`,
/// and playback `Position` in microseconds).
#[must_use]
pub fn extract_candidate_from_mpris_metadata(
    player_id: &str,
    identity: &str,
    xesam_url: Option<&str>,
    title: &str,
    position_us: Option<i64>,
) -> Option<HandoffCandidate> {
    let raw_url = xesam_url?.trim();
    let validated = validate_http_handoff_url(raw_url).ok()?;
    let app = if identity.trim().is_empty() {
        player_id
            .strip_prefix("org.mpris.MediaPlayer2.")
            .unwrap_or(player_id)
    } else {
        identity.trim()
    };
    let clean_app = truncate_utf8(app, MAX_NAME_BYTES);
    let clean_title = if title.trim().is_empty() {
        truncate_utf8(&validated.url, MAX_TITLE_BYTES)
    } else {
        truncate_utf8(title.trim(), MAX_TITLE_BYTES)
    };

    let kind = if is_youtube_url(&validated.url) {
        let secs_u64 = u64::try_from(position_us.unwrap_or(0).max(0)).unwrap_or(0) / 1_000_000;
        let position_secs = u32::try_from(secs_u64).unwrap_or(u32::MAX);
        let ts_url =
            build_youtube_timestamp_url(&validated.url, position_secs).unwrap_or(validated.url);
        HandoffCandidateKind::YouTubeVideo {
            url: ts_url,
            position_secs,
        }
    } else {
        HandoffCandidateKind::BrowserTab { url: validated.url }
    };

    Some(HandoffCandidate {
        kind,
        app_name: clean_app,
        title: clean_title,
        window_id: None,
    })
}

/// Extract the first validated `http://` or `https://` URL embedded in a window title, if any.
#[must_use]
pub fn extract_url_from_window_title(title: &str) -> Option<String> {
    for token in title.split_whitespace() {
        let trimmed = token
            .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';'));
        if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            && let Ok(valid) = validate_http_handoff_url(trimmed)
        {
            return Some(valid.url);
        }
    }
    None
}

/// Enumerate top-level windows for the `ReZume` Window Chooser without panicking in headless CI.
pub fn probe_window_chooser() -> Result<Vec<WindowChooserEntry>, PlatformError> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("DISPLAY").is_none() {
            return Ok(Vec::new());
        }
        let active_wid = x11_active_window_id();
        let windows = match list_windows() {
            Ok(w) => w,
            Err(err) => {
                tracing::debug!("X11 window chooser probe skipped: {err}");
                return Ok(Vec::new());
            }
        };
        Ok(windows
            .into_iter()
            .map(|w| WindowChooserEntry {
                is_foreground: active_wid.is_some_and(|aid| aid == w.window_id),
                window_id: w.window_id,
                app_name: w.app_name,
                title: w.title,
                monitor_id: w.monitor_id,
            })
            .collect())
    }
    #[cfg(target_os = "windows")]
    {
        let fg_id = windows_foreground_window_id();
        let windows = list_windows()?;
        Ok(windows
            .into_iter()
            .map(|w| WindowChooserEntry {
                is_foreground: fg_id.is_some_and(|fid| fid == w.window_id),
                window_id: w.window_id,
                app_name: w.app_name,
                title: w.title,
                monitor_id: w.monitor_id,
            })
            .collect())
    }
    #[cfg(target_os = "macos")]
    {
        let windows = match list_windows() {
            Ok(w) => w,
            Err(err) => {
                tracing::debug!("CGWindow chooser probe skipped: {err}");
                return Ok(Vec::new());
            }
        };
        Ok(windows
            .into_iter()
            .enumerate()
            .map(|(idx, w)| WindowChooserEntry {
                window_id: w.window_id,
                app_name: w.app_name,
                title: w.title,
                monitor_id: w.monitor_id,
                is_foreground: idx == 0,
            })
            .collect())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = list_windows;
        Ok(Vec::new())
    }
}

#[cfg(target_os = "linux")]
fn x11_active_window_id() -> Option<u64> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    let atom = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let prop = conn
        .get_property(false, root, atom, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    if prop.format == 32 && prop.value.len() >= 4 {
        let wid = u32::from_ne_bytes([prop.value[0], prop.value[1], prop.value[2], prop.value[3]]);
        if wid != 0 {
            return Some(u64::from(wid));
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_foreground_window_id() -> Option<u64> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    // SAFETY: `GetForegroundWindow` returns the current foreground `HWND` (or null).
    let hwnd = unsafe { GetForegroundWindow() };
    let raw = hwnd.0 as usize as u64;
    (raw != 0).then_some(raw)
}

#[cfg(target_os = "linux")]
async fn probe_linux_mpris_candidates() -> Vec<HandoffCandidate> {
    use std::collections::HashMap;
    use std::time::Duration;

    use zbus::proxy::{Builder as ProxyBuilder, CacheProperties};
    use zbus::{OwnedVariant, Proxy, Variant};

    const PREFIX: &str = "org.mpris.MediaPlayer2.";
    const PATH: &str = "/org/mpris/MediaPlayer2";
    const ROOT_IFACE: &str = "org.mpris.MediaPlayer2";
    const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";

    let Ok(Ok(conn)) =
        tokio::time::timeout(Duration::from_secs(2), zbus::Connection::session()).await
    else {
        return Vec::new();
    };
    let Ok(bus) = zbus::fdo::DBusProxy::new(&conn).await else {
        return Vec::new();
    };
    let Ok(names) = bus.list_names().await else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for player_id in names
        .into_iter()
        .map(|n| n.to_string())
        .filter(|n| n.starts_with(PREFIX) && n.len() <= MAX_NAME_BYTES)
        .take(16)
    {
        let identity = if let Ok(root_proxy) = ProxyBuilder::<Proxy<'_>>::new(&conn)
            .cache_properties(CacheProperties::No)
            .destination(player_id.as_str())
            .path(PATH)
            .interface(ROOT_IFACE)
            .build()
            .await
        {
            root_proxy
                .get_property::<String>("Identity")
                .await
                .unwrap_or_default()
        } else {
            String::new()
        };

        let Ok(player_proxy) = ProxyBuilder::<Proxy<'_>>::new(&conn)
            .cache_properties(CacheProperties::No)
            .destination(player_id.as_str())
            .path(PATH)
            .interface(PLAYER_IFACE)
            .build()
            .await
        else {
            continue;
        };

        let Ok(meta) = player_proxy
            .get_property::<HashMap<String, OwnedVariant>>("Metadata")
            .await
        else {
            continue;
        };
        let get_str = |key: &str| -> Option<String> {
            meta.get(key).and_then(|ov| {
                let v: &Variant<'_> = ov;
                match v {
                    Variant::Str(s) => Some(s.to_string()),
                    _ => None,
                }
            })
        };
        let xesam_url = get_str("xesam:url");
        let title = get_str("xesam:title").unwrap_or_default();
        let position_us: Option<i64> = player_proxy.get_property("Position").await.ok();
        if let Some(cand) = extract_candidate_from_mpris_metadata(
            &player_id,
            &identity,
            xesam_url.as_deref(),
            &title,
            position_us,
        ) {
            out.push(cand);
        }
    }
    out
}

/// Probe active `ReZume` handoff candidates (`BrowserTab`, `YouTubeVideo`, `Document`) and
/// `WindowChooserEntry` items safely for both desktop sessions and headless CI runners.
pub async fn probe_handoff_candidates() -> ReZumeOsProbe {
    let windows = tokio::task::spawn_blocking(probe_window_chooser)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

    let mut candidates = Vec::new();
    let mut seen_urls = HashSet::new();

    #[cfg(target_os = "linux")]
    let (supported, backend) = {
        for cand in probe_linux_mpris_candidates().await {
            match &cand.kind {
                HandoffCandidateKind::BrowserTab { url }
                | HandoffCandidateKind::YouTubeVideo { url, .. } => {
                    seen_urls.insert(url.clone());
                }
                HandoffCandidateKind::Document { .. } => {}
            }
            candidates.push(cand);
        }
        (true, "linux-mpris2-x11")
    };
    #[cfg(target_os = "windows")]
    let (supported, backend) = (true, "windows-win32-uia");
    #[cfg(target_os = "macos")]
    let (supported, backend) = (true, "macos-cgwindow");
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    let (supported, backend) = (false, "mobile-bridge");

    for win in &windows {
        if candidates.len() >= MAX_REZUME_CANDIDATES {
            break;
        }
        if let Some(url) = extract_url_from_window_title(&win.title)
            && seen_urls.insert(url.clone())
        {
            let kind = if is_youtube_url(&url) {
                HandoffCandidateKind::YouTubeVideo {
                    url,
                    position_secs: 0,
                }
            } else {
                HandoffCandidateKind::BrowserTab { url }
            };
            candidates.push(HandoffCandidate {
                kind,
                app_name: win.app_name.clone(),
                title: win.title.clone(),
                window_id: Some(win.window_id),
            });
        } else if !win.title.trim().is_empty() && win.is_foreground {
            candidates.push(HandoffCandidate {
                kind: HandoffCandidateKind::Document {
                    title: win.title.clone(),
                    path_hint: None,
                },
                app_name: win.app_name.clone(),
                title: win.title.clone(),
                window_id: Some(win.window_id),
            });
        }
    }

    let detail = format!(
        "{backend}: {} window(s), {} candidate(s)",
        windows.len(),
        candidates.len()
    );
    ReZumeOsProbe {
        supported,
        backend,
        windows,
        candidates,
        detail,
    }
}

/// Open a validated `http://` or `https://` `ReZume` handoff URL via argv-only OS handler.
pub fn open_validated_handoff_url(url: &str) -> Result<(), PlatformError> {
    let validated = validate_http_handoff_url(url)?;
    #[cfg(target_os = "linux")]
    let (program, args) = ("xdg-open", vec![validated.url]);
    #[cfg(target_os = "macos")]
    let (program, args) = ("open", vec![validated.url]);
    #[cfg(target_os = "windows")]
    let (program, args) = (
        "rundll32.exe",
        vec!["url.dll,FileProtocolHandler".to_string(), validated.url],
    );

    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        Command::new(program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = validated;
        Err(PlatformError::SingleInstance(
            "OS browser handoff requires Android/iOS platform bridge".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation_ipv6_youtube_and_window_title_parsing() {
        let ipv6 =
            validate_http_handoff_url("https://[::1]:8443/live?a=1").expect("valid IPv6 https url");
        assert!(ipv6.is_https);

        assert!(!is_youtube_url("https://evil-youtube.com/watch?v=1"));
        assert!(is_youtube_url("https://youtu.be/abc"));

        assert_eq!(
            extract_url_from_window_title("Docs (https://example.org/guide) - Browser"),
            Some("https://example.org/guide".to_string())
        );
        assert_eq!(
            extract_url_from_window_title("XSS javascript:alert(1) - Browser"),
            None
        );
    }
}
