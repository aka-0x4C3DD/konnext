use std::fs;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use konnext_proto::desktop_deep::{
    DebugTelemetrySnapshot, MAX_DIAGNOSTIC_ENGINES, MAX_DIAGNOSTIC_LINES,
    MAX_DIAGNOSTIC_TEXT_BYTES, PeerDiagnosticLine,
};
use konnext_proto::media::VideoCodec;
use konnext_proto::offnet::TransportKind;
use konnext_proto::screen::MAX_NAME_BYTES;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineAvailability {
    Active,
    Standby,
    Unavailable(String),
}

impl EngineAvailability {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Active => "Active".to_string(),
            Self::Standby => "Standby".to_string(),
            Self::Unavailable(why) => format!("Unavailable ({why})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnginesStatus {
    pub quic_active: bool,
    pub quic_port: u16,
    pub mdns_active: bool,
    pub ble_gatt: EngineAvailability,
    pub wifi_direct: EngineAvailability,
    pub video_codec: VideoCodec,
    pub video_backend: String,
    pub kvm_backend: String,
    pub clipboard_guard: &'static str,
}

impl Default for EnginesStatus {
    fn default() -> Self {
        Self {
            quic_active: false,
            quic_port: 47900,
            mdns_active: false,
            ble_gatt: EngineAvailability::Standby,
            wifi_direct: EngineAvailability::Standby,
            video_codec: VideoCodec::RawRgba8,
            video_backend: "RawRgba8/Png".to_string(),
            kvm_backend: default_kvm_backend_label().to_string(),
            clipboard_guard: "Concealed + OTP + Keyring AEAD",
        }
    }
}

impl EnginesStatus {
    #[must_use]
    pub fn to_engine_entries(&self) -> Vec<(EngineAvailability, String)> {
        let mut entries = vec![
            (
                if self.quic_active {
                    EngineAvailability::Active
                } else {
                    EngineAvailability::Unavailable("offline".to_string())
                },
                format!(
                    "QUIC mTLS ({})",
                    if self.quic_active {
                        format!(":{}", self.quic_port)
                    } else {
                        "offline".to_string()
                    }
                ),
            ),
            (
                if self.mdns_active {
                    EngineAvailability::Active
                } else {
                    EngineAvailability::Standby
                },
                format!(
                    "mDNS-SD ({})",
                    if self.mdns_active {
                        "advertising"
                    } else {
                        "standby"
                    }
                ),
            ),
            (
                self.ble_gatt.clone(),
                format!("BLE GATT ({})", self.ble_gatt.label()),
            ),
            (
                self.wifi_direct.clone(),
                format!("Wi-Fi Direct ({})", self.wifi_direct.label()),
            ),
            (
                EngineAvailability::Active,
                format!("VideoCodec {:?} ({})", self.video_codec, self.video_backend),
            ),
            (
                EngineAvailability::Active,
                format!("KVM ({})", self.kvm_backend),
            ),
            (
                EngineAvailability::Active,
                format!("Clipboard Guard ({})", self.clipboard_guard),
            ),
        ];
        entries.truncate(MAX_DIAGNOSTIC_ENGINES);
        for (_, item) in &mut entries {
            *item = truncate_utf8(item, MAX_NAME_BYTES);
        }
        entries
    }

    #[must_use]
    pub fn to_engines_in_use(&self) -> Vec<String> {
        self.to_engine_entries()
            .into_iter()
            .map(|(_, item)| item)
            .collect()
    }

    #[must_use]
    pub fn to_snapshot(
        &self,
        transport: TransportKind,
        rtt_ms: u32,
        dropped_datagrams: u64,
        lines: Vec<PeerDiagnosticLine>,
    ) -> DebugTelemetrySnapshot {
        let mut clean_lines: Vec<PeerDiagnosticLine> = lines
            .into_iter()
            .take(MAX_DIAGNOSTIC_LINES)
            .map(|mut line| {
                line.subsystem = truncate_utf8(&line.subsystem, MAX_NAME_BYTES);
                line.message = truncate_utf8(
                    &redact_diagnostics(&line.message),
                    MAX_DIAGNOSTIC_TEXT_BYTES,
                );
                line
            })
            .collect();
        if clean_lines.is_empty() {
            clean_lines.push(PeerDiagnosticLine {
                timestamp_ms: 0,
                severity: konnext_proto::desktop_deep::DiagnosticSeverity::Info,
                subsystem: "debug".to_string(),
                message: "telemetry active (redacted)".to_string(),
            });
        }
        DebugTelemetrySnapshot {
            transport,
            engines_in_use: self.to_engines_in_use(),
            rtt_ms,
            dropped_datagrams,
            lines: clean_lines,
        }
    }
}

pub trait TransportProbe: Send + Sync {
    fn probe_offnet(&self) -> (EngineAvailability, EngineAvailability) {
        (EngineAvailability::Standby, EngineAvailability::Standby)
    }

    fn probe_offnet_async(
        &self,
    ) -> Pin<Box<dyn Future<Output = (EngineAvailability, EngineAvailability)> + Send + '_>> {
        Box::pin(std::future::ready(self.probe_offnet()))
    }

    fn active_video_backend(&self) -> (VideoCodec, String) {
        let caps = konnext_platform::video_codec::probe_codec_capabilities();
        let codec = caps
            .supported_codecs
            .first()
            .copied()
            .unwrap_or(VideoCodec::H264);
        (codec, caps.backend_name)
    }
}

#[derive(Debug, Default)]
pub struct DefaultTransportProbe;

impl TransportProbe for DefaultTransportProbe {
    fn probe_offnet(&self) -> (EngineAvailability, EngineAvailability) {
        if let Ok(handle) = tokio::runtime::Handle::try_current()
            && handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        {
            return tokio::task::block_in_place(|| handle.block_on(probe_real_offnet_adapters()));
        }
        (EngineAvailability::Standby, EngineAvailability::Standby)
    }

    fn probe_offnet_async(
        &self,
    ) -> Pin<Box<dyn Future<Output = (EngineAvailability, EngineAvailability)> + Send + '_>> {
        Box::pin(probe_real_offnet_adapters())
    }
}

async fn probe_real_offnet_adapters() -> (EngineAvailability, EngineAvailability) {
    let ble_fut = tokio::time::timeout(Duration::from_millis(1200), probe_ble_availability());
    let wfd_fut = tokio::time::timeout(
        Duration::from_millis(1200),
        probe_wifi_direct_availability(),
    );
    let (ble_res, wfd_res) = tokio::join!(ble_fut, wfd_fut);
    let ble = ble_res.unwrap_or_else(|_| EngineAvailability::Unavailable("probe timeout".into()));
    let wfd = wfd_res.unwrap_or_else(|_| EngineAvailability::Unavailable("probe timeout".into()));
    (ble, wfd)
}

async fn probe_ble_availability() -> EngineAvailability {
    match konnext_net::ble_transport::probe_ble_adapters().await {
        Ok(adapters) if adapters.iter().any(|a| a.powered) => EngineAvailability::Active,
        Ok(adapters) if !adapters.is_empty() => EngineAvailability::Standby,
        Ok(_) => {
            #[cfg(target_os = "linux")]
            if let Some(st) = probe_ble_bluez_fallback().await {
                return st;
            }
            EngineAvailability::Unavailable("no BLE adapter".to_string())
        }
        Err(err) => {
            #[cfg(target_os = "linux")]
            if let Some(st) = probe_ble_bluez_fallback().await {
                return st;
            }
            EngineAvailability::Unavailable(truncate_utf8(&err.to_string(), 48))
        }
    }
}

#[cfg(target_os = "linux")]
async fn probe_ble_bluez_fallback() -> Option<EngineAvailability> {
    if let Ok(bz) = konnext_net::ble_transport::probe_bluez_dbus_adapters().await {
        if bz.iter().any(|a| a.powered) {
            return Some(EngineAvailability::Active);
        }
        if !bz.is_empty() {
            return Some(EngineAvailability::Standby);
        }
    }
    None
}

async fn probe_wifi_direct_availability() -> EngineAvailability {
    match konnext_net::wifi_direct::probe_wifi_direct().await {
        Ok(caps) if caps.p2p_supported || caps.softap_supported => EngineAvailability::Active,
        Ok(caps) if !caps.interface_names.is_empty() => EngineAvailability::Standby,
        Ok(_) => EngineAvailability::Unavailable("no P2P/AP interface".to_string()),
        Err(err) => EngineAvailability::Unavailable(truncate_utf8(&err.to_string(), 48)),
    }
}

#[must_use]
pub const fn default_kvm_backend_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "Win32 SendInput + RawInput"
    } else if cfg!(target_os = "macos") {
        "macOS CGEvent + HID"
    } else if cfg!(target_os = "android") {
        "Android Accessibility + Touch/HID bridge"
    } else if cfg!(target_os = "ios") {
        "iOS Touch + BLE HID bridge"
    } else {
        "Wayland XDG InputCapture/EIS + X11 XTest"
    }
}

#[must_use]
pub fn redact_diagnostics(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_pem_block = false;
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.contains("-----BEGIN ") && trimmed.contains("KEY-----") {
            in_pem_block = true;
            out.push_str("[REDACTED_KEY]\n");
            continue;
        }
        if in_pem_block {
            if trimmed.contains("-----END ") && trimmed.contains("KEY-----") {
                in_pem_block = false;
            }
            continue;
        }
        let scrubbed = redact_line(line);
        out.push_str(&scrubbed);
        out.push('\n');
    }
    if !input.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

fn redact_line(line: &str) -> String {
    let mut current = line.to_string();
    for (needle, tag) in [
        ("clipboard_text=", "[REDACTED_CONTENT]"),
        ("drop_text=", "[REDACTED_CONTENT]"),
        ("clip_draft=", "[REDACTED_CONTENT]"),
        ("drop_draft=", "[REDACTED_CONTENT]"),
        ("auth_token=", "[REDACTED_TOKEN]"),
        ("token=", "[REDACTED_TOKEN]"),
        ("token:", "[REDACTED_TOKEN]"),
        ("Bearer ", "[REDACTED_TOKEN]"),
        ("password=", "[REDACTED_SECRET]"),
        ("shared_secret=", "[REDACTED_SECRET]"),
        ("secret=", "[REDACTED_SECRET]"),
        ("sas_code=", "[REDACTED_SAS]"),
        ("SAS:", "[REDACTED_SAS]"),
        ("sas=", "[REDACTED_SAS]"),
        ("otp=", "[REDACTED_OTP]"),
        ("OTP:", "[REDACTED_OTP]"),
    ] {
        current = scrub_keyed_value(&current, needle, tag);
    }
    scrub_digit_secrets(&current)
}

fn scrub_keyed_value(input: &str, needle: &str, replacement: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle_lc = needle.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut pos = 0;

    while let Some(rel) = lower[pos..].find(&needle_lc) {
        let match_start = pos + rel;
        result.push_str(&input[pos..match_start]);
        result.push_str(needle);
        let val_start = match_start + needle.len();
        let rest = &input[val_start..];
        let trimmed_ws = rest.len() - rest.trim_start_matches(' ').len();
        if trimmed_ws > 0 {
            result.push_str(&rest[..trimmed_ws]);
        }
        let after_ws = &rest[trimmed_ws..];
        let consumed = if let Some(quoted_rest) = after_ws.strip_prefix('"') {
            if let Some(end_quote) = quoted_rest.find('"') {
                1 + end_quote + 1
            } else {
                after_ws.len()
            }
        } else {
            after_ws
                .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')'))
                .unwrap_or(after_ws.len())
        };
        result.push_str(replacement);
        pos = val_start + trimmed_ws + consumed;
    }
    result.push_str(&input[pos..]);
    result
}

fn scrub_digit_secrets(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let has_sas = lower.contains("sas") || lower.contains("pairing");
    let has_otp = lower.contains("otp")
        || lower.contains("verification")
        || lower.contains("passcode")
        || lower.contains("2fa");
    if !has_sas && !has_otp {
        return line.to_string();
    }

    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let len = i - start;
            if has_sas && len == 6 {
                out.push_str("[REDACTED_SAS]");
            } else if has_otp && (4..=8).contains(&len) {
                out.push_str("[REDACTED_OTP]");
            } else {
                out.push_str(&line[start..i]);
            }
        } else {
            let ch = line[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

#[must_use]
pub fn read_redacted_log_tail(config_dir: &Path, max_lines: usize) -> String {
    let log_path = config_dir.join("logs").join("konnext.log");
    let Ok(raw) = fs::read_to_string(log_path) else {
        return String::new();
    };
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let tail = lines[start..].join("\n");
    redact_diagnostics(&tail)
}

#[must_use]
pub fn build_redacted_report(
    engines: &EnginesStatus,
    telemetry_lines: &[PeerDiagnosticLine],
    log_tail: &str,
) -> String {
    let mut sections = Vec::new();
    sections.push(format!(
        "Engines in use:\n{}",
        engines
            .to_engines_in_use()
            .into_iter()
            .map(|e| format!("  - {e}"))
            .collect::<Vec<_>>()
            .join("\n")
    ));
    if !telemetry_lines.is_empty() {
        let diag = telemetry_lines
            .iter()
            .map(|l| format!("[{:?}] {}: {}", l.severity, l.subsystem, l.message))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("Peer diagnostics:\n{}", redact_diagnostics(&diag)));
    }
    if !log_tail.trim().is_empty() {
        sections.push(format!(
            "Logs (redacted):\n{}",
            redact_diagnostics(log_tail)
        ));
    }
    sections.join("\n\n")
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}
