//! Strict-argv `adb` wire/CLI client and USB keyboard ISO-layout HID passthrough.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Command;

use konnext_proto::message::DEFAULT_AUTO_ACCEPT_CAP_BYTES;
use konnext_proto::mobile::{MAX_ISO_LAYOUT_BYTES, MAX_PHONENET_HOST_BYTES, UsbKeyboardHidEvent};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::error::NetError;

pub const DEFAULT_ADB_SERVER_PORT: u16 = 5037;
const MAX_ADB_WIRE_PAYLOAD_BYTES: usize = 1024 * 1024;
const MAX_ADB_SERIAL_BYTES: usize = 128;

/// Device entry parsed from `host:devices-l` or `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDeviceEntry {
    pub serial: String,
    pub state: String,
    pub model: Option<String>,
    pub product: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
}

/// Loopback ADB server (`127.0.0.1:5037`) wire client + strict-argv `adb` subprocess wrapper.
#[derive(Debug, Clone)]
pub struct AdbClient {
    server_addr: SocketAddr,
    adb_bin: PathBuf,
}

impl Default for AdbClient {
    fn default() -> Self {
        Self {
            server_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_ADB_SERVER_PORT),
            adb_bin: PathBuf::from("adb"),
        }
    }
}

impl AdbClient {
    /// Construct an [`AdbClient`] targeting a loopback ADB server (`127.0.0.1` / `::1`).
    pub fn with_server_addr(server_addr: SocketAddr) -> Result<Self, NetError> {
        if !server_addr.ip().is_loopback() {
            return Err(NetError::AddressBlocked(server_addr.ip()));
        }
        Ok(Self {
            server_addr,
            adb_bin: PathBuf::from("adb"),
        })
    }

    /// Override the `adb` executable path (without shell wrapping).
    #[must_use]
    pub fn with_adb_bin(mut self, adb_bin: PathBuf) -> Self {
        self.adb_bin = adb_bin;
        self
    }

    #[must_use]
    pub const fn server_addr(&self) -> SocketAddr {
        self.server_addr
    }

    /// Send an ADB protocol command over TCP and read its `OKAY<4hex><payload>` response.
    pub async fn send_command_with_payload(&self, command: &str) -> Result<String, NetError> {
        if command.is_empty() || command.len() > 0xFFFF || command.contains('\0') {
            return Err(NetError::UsbAdb("invalid ADB wire command".into()));
        }
        let mut sock = TcpStream::connect(self.server_addr).await?;
        let frame = format!("{:04x}{command}", command.len());
        sock.write_all(frame.as_bytes()).await?;

        let mut status = [0u8; 4];
        sock.read_exact(&mut status).await?;
        match &status {
            b"OKAY" => read_adb_length_prefixed_string(&mut sock).await,
            b"FAIL" => {
                let err = read_adb_length_prefixed_string(&mut sock).await?;
                Err(NetError::UsbAdb(format!("ADB FAIL: {err}")))
            }
            other => Err(NetError::UsbAdb(format!(
                "unexpected ADB status bytes: {other:?}"
            ))),
        }
    }

    /// Query connected devices via ADB `host:devices-l` wire framing.
    pub async fn devices_l(&self) -> Result<Vec<AdbDeviceEntry>, NetError> {
        let raw = self.send_command_with_payload("host:devices-l").await?;
        Ok(parse_devices_l_output(&raw))
    }

    /// Build strict argv for `adb devices -l`.
    #[must_use]
    pub fn devices_l_argv() -> Vec<String> {
        vec!["devices".to_string(), "-l".to_string()]
    }

    /// Validate and build strict argv for `adb pair <host>:<port> <6-digit-code>`.
    pub fn pair_argv(host: &str, port: u16, pair_code: &str) -> Result<Vec<String>, NetError> {
        let endpoint = validate_adb_endpoint(host, port)?;
        validate_pair_code(pair_code)?;
        Ok(vec!["pair".to_string(), endpoint, pair_code.to_string()])
    }

    /// Validate and build strict argv for `adb connect <host>:<port>`.
    pub fn connect_argv(host: &str, port: u16) -> Result<Vec<String>, NetError> {
        let endpoint = validate_adb_endpoint(host, port)?;
        Ok(vec!["connect".to_string(), endpoint])
    }

    /// Validate and build strict argv for `adb -s <serial> reverse <remote> <local>`.
    pub fn reverse_argv(
        serial: &str,
        remote_spec: &str,
        local_spec: &str,
    ) -> Result<Vec<String>, NetError> {
        validate_adb_serial(serial)?;
        validate_port_spec(remote_spec)?;
        validate_port_spec(local_spec)?;
        Ok(vec![
            "-s".to_string(),
            serial.to_string(),
            "reverse".to_string(),
            remote_spec.to_string(),
            local_spec.to_string(),
        ])
    }

    /// Validate and build strict argv for `adb -s <serial> forward <local> <remote>`.
    pub fn forward_argv(
        serial: &str,
        local_spec: &str,
        remote_spec: &str,
    ) -> Result<Vec<String>, NetError> {
        validate_adb_serial(serial)?;
        validate_port_spec(local_spec)?;
        validate_port_spec(remote_spec)?;
        Ok(vec![
            "-s".to_string(),
            serial.to_string(),
            "forward".to_string(),
            local_spec.to_string(),
            remote_spec.to_string(),
        ])
    }

    /// Canonicalize `.apk`, verify its BLAKE3 digest, and build strict argv for `adb -s <serial> install -r <apk>`.
    pub fn install_argv(
        serial: &str,
        apk_path: &Path,
        expected_blake3: Option<[u8; 32]>,
    ) -> Result<(Vec<String>, [u8; 32]), NetError> {
        validate_adb_serial(serial)?;
        let (canonical, _, digest) = verify_apk_blake3(apk_path, expected_blake3)?;
        let path_str = canonical
            .to_str()
            .ok_or_else(|| NetError::UnsafePath("non-UTF8 canonical APK path".into()))?
            .to_string();
        if path_str.starts_with('-') {
            return Err(NetError::UnsafePath(
                "APK path cannot begin with '-'".into(),
            ));
        }
        Ok((
            vec![
                "-s".to_string(),
                serial.to_string(),
                "install".to_string(),
                "-r".to_string(),
                path_str,
            ],
            digest,
        ))
    }

    /// Execute pre-validated `adb` arguments directly without shell interpolation.
    pub async fn run_argv(&self, argv: Vec<String>) -> Result<String, NetError> {
        let bin = self.adb_bin.clone();
        tokio::task::spawn_blocking(move || {
            let output = Command::new(&bin).args(&argv).output()?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                return Err(NetError::UsbAdb(format!(
                    "adb exited with {}: {stderr} {stdout}",
                    output.status
                )));
            }
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        })
        .await
        .map_err(|e| NetError::UsbAdb(format!("adb join failure: {e}")))?
    }

    /// Pair via `adb pair <host>:<port> <pair_code>` using strict argv.
    pub async fn pair(&self, host: &str, port: u16, pair_code: &str) -> Result<String, NetError> {
        let argv = Self::pair_argv(host, port, pair_code)?;
        self.run_argv(argv).await
    }

    /// Connect via `adb connect <host>:<port>` using strict argv.
    pub async fn connect(&self, host: &str, port: u16) -> Result<String, NetError> {
        let argv = Self::connect_argv(host, port)?;
        self.run_argv(argv).await
    }

    /// Configure `adb -s <serial> reverse <remote> <local>` using strict argv.
    pub async fn reverse(
        &self,
        serial: &str,
        remote_spec: &str,
        local_spec: &str,
    ) -> Result<String, NetError> {
        let argv = Self::reverse_argv(serial, remote_spec, local_spec)?;
        self.run_argv(argv).await
    }

    /// Configure `adb -s <serial> forward <local> <remote>` using strict argv.
    pub async fn forward(
        &self,
        serial: &str,
        local_spec: &str,
        remote_spec: &str,
    ) -> Result<String, NetError> {
        let argv = Self::forward_argv(serial, local_spec, remote_spec)?;
        self.run_argv(argv).await
    }

    /// Verify `.apk` BLAKE3 digest and run `adb -s <serial> install -r <canonical_apk>`.
    pub async fn install_apk(
        &self,
        serial: &str,
        apk_path: &Path,
        expected_blake3: Option<[u8; 32]>,
    ) -> Result<(String, [u8; 32]), NetError> {
        let (argv, digest) = Self::install_argv(serial, apk_path, expected_blake3)?;
        let out = self.run_argv(argv).await?;
        Ok((out, digest))
    }
}

async fn read_adb_length_prefixed_string(sock: &mut TcpStream) -> Result<String, NetError> {
    let mut len_hdr = [0u8; 4];
    sock.read_exact(&mut len_hdr).await?;
    let hex_str = std::str::from_utf8(&len_hdr)
        .map_err(|_| NetError::UsbAdb("non-UTF8 ADB length header".into()))?;
    let len = usize::from_str_radix(hex_str, 16)
        .map_err(|_| NetError::UsbAdb(format!("invalid ADB hex length {hex_str}")))?;
    if len > MAX_ADB_WIRE_PAYLOAD_BYTES {
        return Err(NetError::UsbAdb("ADB payload exceeds 1 MiB cap".into()));
    }
    let mut body = vec![0u8; len];
    sock.read_exact(&mut body).await?;
    String::from_utf8(body).map_err(|_| NetError::UsbAdb("non-UTF8 ADB payload".into()))
}

#[must_use]
pub fn parse_devices_l_output(raw: &str) -> Vec<AdbDeviceEntry> {
    raw.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("List of devices") {
                return None;
            }
            let mut parts = trimmed.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next()?.to_string();
            let mut model = None;
            let mut product = None;
            let mut device = None;
            let mut transport_id = None;
            for kv in parts {
                if let Some((k, v)) = kv.split_once(':') {
                    match k {
                        "model" => model = Some(v.to_string()),
                        "product" => product = Some(v.to_string()),
                        "device" => device = Some(v.to_string()),
                        "transport_id" => transport_id = Some(v.to_string()),
                        _ => {}
                    }
                }
            }
            Some(AdbDeviceEntry {
                serial,
                state,
                model,
                product,
                device,
                transport_id,
            })
        })
        .collect()
}

fn validate_adb_endpoint(host: &str, port: u16) -> Result<String, NetError> {
    if port == 0 || host.is_empty() || host.len() > MAX_PHONENET_HOST_BYTES {
        return Err(NetError::UsbAdb("invalid ADB host or port".into()));
    }
    if host.starts_with('-') {
        return Err(NetError::UsbAdb("ADB host cannot begin with '-'".into()));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if ip.is_unspecified() || ip.is_multicast() {
            return Err(NetError::AddressBlocked(ip));
        }
        return Ok(match ip {
            IpAddr::V4(_) => format!("{ip}:{port}"),
            IpAddr::V6(_) => format!("[{ip}]:{port}"),
        });
    }
    if host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
    {
        return Err(NetError::UsbAdb(format!("unsafe ADB hostname: {host}")));
    }
    Ok(format!("{host}:{port}"))
}

fn validate_pair_code(code: &str) -> Result<(), NetError> {
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(NetError::UsbAdb(
            "ADB Wireless Debugging pairing code must be 6 digits".into(),
        ))
    }
}

fn validate_adb_serial(serial: &str) -> Result<(), NetError> {
    if serial.is_empty()
        || serial.len() > MAX_ADB_SERIAL_BYTES
        || serial.starts_with('-')
        || !serial
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
    {
        return Err(NetError::UsbAdb(format!("invalid ADB serial {serial}")));
    }
    Ok(())
}

fn validate_port_spec(spec: &str) -> Result<(), NetError> {
    if let Some(port_str) = spec.strip_prefix("tcp:") {
        let port = port_str
            .parse::<u16>()
            .map_err(|_| NetError::UsbAdb(format!("invalid tcp port spec {spec}")))?;
        if port == 0 {
            return Err(NetError::UsbAdb("tcp:0 is not allowed".into()));
        }
        return Ok(());
    }
    if let Some(name) = spec.strip_prefix("localabstract:")
        && !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Ok(());
    }
    Err(NetError::UsbAdb(format!(
        "unsupported ADB forward/reverse spec {spec}"
    )))
}

/// Canonicalize a `.apk` path, enforce size/extension bounds, and compute/verify its BLAKE3 digest.
pub fn verify_apk_blake3(
    apk_path: &Path,
    expected_blake3: Option<[u8; 32]>,
) -> Result<(PathBuf, u64, [u8; 32]), NetError> {
    let raw_str = apk_path.to_string_lossy();
    if raw_str.is_empty() || raw_str.contains('\0') {
        return Err(NetError::UnsafePath("empty or NUL APK path".into()));
    }
    let canonical = std::fs::canonicalize(apk_path)?;
    let meta = std::fs::metadata(&canonical)?;
    if !meta.is_file() {
        return Err(NetError::UnsafePath(
            "APK path is not a regular file".into(),
        ));
    }
    let size = meta.len();
    if size == 0 || size > DEFAULT_AUTO_ACCEPT_CAP_BYTES {
        return Err(NetError::UnsafePath(
            "APK file empty or exceeds maximum transfer cap".into(),
        ));
    }
    let ext_ok = canonical
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("apk"));
    if !ext_ok {
        return Err(NetError::UnsafePath(
            "package file must have .apk extension".into(),
        ));
    }

    let mut file = std::fs::File::open(&canonical)?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hasher)?;
    let digest = *hasher.finalize().as_bytes();

    if let Some(expected) = expected_blake3
        && !bool::from(digest.ct_eq(&expected))
    {
        return Err(NetError::IntegrityMismatch);
    }
    Ok((canonical, size, digest))
}

/// Decoded USB keyboard event mapped back from [`UsbKeyboardHidEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedUsbKey {
    pub scancode: u32,
    pub modifiers: u8,
    pub pressed: bool,
    pub iso_layout: String,
    pub key_label: &'static str,
}

/// USB keyboard HID Usage Page `0x07` encoder/decoder supporting ISO regional layouts (`US`, `DE`, `UK`, `FR`, `JP`, etc.).
pub struct UsbKeyboardPassthrough;

impl UsbKeyboardPassthrough {
    /// Validate an ISO layout code matching [`UsbKeyboardHidEvent`].
    pub fn validate_iso_layout(layout: &str) -> Result<(), NetError> {
        if layout.is_empty()
            || layout.len() > MAX_ISO_LAYOUT_BYTES
            || !layout
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(NetError::UsbAdb(format!("invalid ISO layout '{layout}'")));
        }
        Ok(())
    }

    /// Encode an OS scancode (Linux evdev keycode) + ISO layout into a validated [`UsbKeyboardHidEvent`].
    pub fn encode_event(
        scancode: u32,
        modifiers: u8,
        pressed: bool,
        iso_layout: &str,
    ) -> Result<UsbKeyboardHidEvent, NetError> {
        Self::validate_iso_layout(iso_layout)?;
        let canonical = canonical_layout(iso_layout);
        let effective_scancode = apply_layout_scancode_forward(scancode, canonical);
        let hid_usage = evdev_to_hid_usage(effective_scancode)
            .ok_or_else(|| NetError::UsbAdb(format!("unmapped keyboard scancode {scancode}")))?;
        let ev = UsbKeyboardHidEvent {
            hid_usage,
            modifiers,
            pressed,
            iso_layout: iso_layout.to_string(),
        };
        ev.validate()?;
        Ok(ev)
    }

    /// Decode a [`UsbKeyboardHidEvent`] back into OS scancode, modifiers, pressed state, and key label.
    pub fn decode_event(event: &UsbKeyboardHidEvent) -> Result<DecodedUsbKey, NetError> {
        event.validate()?;
        let canonical = canonical_layout(&event.iso_layout);
        let base_scancode = hid_usage_to_evdev(event.hid_usage).ok_or_else(|| {
            NetError::UsbAdb(format!(
                "unsupported HID Usage Page 0x07 code {:#06x}",
                event.hid_usage
            ))
        })?;
        let scancode = apply_layout_scancode_reverse(base_scancode, canonical);
        let key_label = hid_usage_label(event.hid_usage, canonical);
        Ok(DecodedUsbKey {
            scancode,
            modifiers: event.modifiers,
            pressed: event.pressed,
            iso_layout: event.iso_layout.clone(),
            key_label,
        })
    }
}

fn canonical_layout(layout: &str) -> &'static str {
    let upper = layout.to_ascii_uppercase();
    if upper.starts_with("DE") {
        "DE"
    } else if upper.starts_with("FR") {
        "FR"
    } else if upper.starts_with("UK") || upper.starts_with("GB") {
        "UK"
    } else if upper.starts_with("JP") {
        "JP"
    } else if upper.starts_with("ES") {
        "ES"
    } else if upper.starts_with("PT") {
        "PT"
    } else if upper.starts_with("RU") {
        "RU"
    } else if upper.starts_with("TR") {
        "TR"
    } else {
        "US"
    }
}

// Swap layout-specific physical -> HID logical keycodes so remote ISO layouts match host key labels.
const fn apply_layout_scancode_forward(scancode: u32, layout: &str) -> u32 {
    if matches!(layout.as_bytes(), b"DE") {
        match scancode {
            21 => 44, // KEY_Y <-> KEY_Z (QWERTZ)
            44 => 21,
            _ => scancode,
        }
    } else if matches!(layout.as_bytes(), b"FR") {
        match scancode {
            16 => 30, // KEY_Q <-> KEY_A (AZERTY)
            30 => 16,
            17 => 44, // KEY_W <-> KEY_Z (AZERTY)
            44 => 17,
            _ => scancode,
        }
    } else {
        scancode
    }
}

const fn apply_layout_scancode_reverse(scancode: u32, layout: &str) -> u32 {
    // Both DE Y<->Z and FR Q<->A / W<->Z swaps are involutions.
    apply_layout_scancode_forward(scancode, layout)
}

const EVDEV_HID_TABLE: &[(u32, u16, &str)] = &[
    (1, 0x29, "Esc"),
    (2, 0x1E, "1"),
    (3, 0x1F, "2"),
    (4, 0x20, "3"),
    (5, 0x21, "4"),
    (6, 0x22, "5"),
    (7, 0x23, "6"),
    (8, 0x24, "7"),
    (9, 0x25, "8"),
    (10, 0x26, "9"),
    (11, 0x27, "0"),
    (12, 0x2D, "-"),
    (13, 0x2E, "="),
    (14, 0x2A, "Backspace"),
    (15, 0x2B, "Tab"),
    (16, 0x14, "Q"),
    (17, 0x1A, "W"),
    (18, 0x08, "E"),
    (19, 0x15, "R"),
    (20, 0x17, "T"),
    (21, 0x1C, "Y"),
    (22, 0x18, "U"),
    (23, 0x0C, "I"),
    (24, 0x12, "O"),
    (25, 0x13, "P"),
    (26, 0x2F, "["),
    (27, 0x30, "]"),
    (28, 0x28, "Enter"),
    (29, 0xE0, "LeftCtrl"),
    (30, 0x04, "A"),
    (31, 0x16, "S"),
    (32, 0x07, "D"),
    (33, 0x09, "F"),
    (34, 0x0A, "G"),
    (35, 0x0B, "H"),
    (36, 0x0D, "J"),
    (37, 0x0E, "K"),
    (38, 0x0F, "L"),
    (39, 0x33, ";"),
    (40, 0x34, "'"),
    (41, 0x35, "`"),
    (42, 0xE1, "LeftShift"),
    (43, 0x31, "\\"),
    (44, 0x1D, "Z"),
    (45, 0x1B, "X"),
    (46, 0x06, "C"),
    (47, 0x19, "V"),
    (48, 0x05, "B"),
    (49, 0x11, "N"),
    (50, 0x10, "M"),
    (51, 0x36, ","),
    (52, 0x37, "."),
    (53, 0x38, "/"),
    (54, 0xE5, "RightShift"),
    (56, 0xE2, "LeftAlt"),
    (57, 0x2C, "Space"),
    (58, 0x39, "CapsLock"),
    (59, 0x3A, "F1"),
    (60, 0x3B, "F2"),
    (61, 0x3C, "F3"),
    (62, 0x3D, "F4"),
    (63, 0x3E, "F5"),
    (64, 0x3F, "F6"),
    (65, 0x40, "F7"),
    (66, 0x41, "F8"),
    (67, 0x42, "F9"),
    (68, 0x43, "F10"),
    (86, 0x64, "NonUsBackslash"),
    (87, 0x44, "F11"),
    (88, 0x45, "F12"),
    (89, 0x87, "International1"),
    (97, 0xE4, "RightCtrl"),
    (100, 0xE6, "RightAlt"),
    (103, 0x52, "Up"),
    (105, 0x50, "Left"),
    (106, 0x4F, "Right"),
    (108, 0x51, "Down"),
    (111, 0x4C, "Delete"),
    (124, 0x89, "International3"),
    (125, 0xE3, "LeftGui"),
    (126, 0xE7, "RightGui"),
];

fn evdev_to_hid_usage(scancode: u32) -> Option<u16> {
    EVDEV_HID_TABLE
        .iter()
        .find_map(|&(sc, hid, _)| (sc == scancode).then_some(hid))
}

fn hid_usage_to_evdev(hid_usage: u16) -> Option<u32> {
    EVDEV_HID_TABLE
        .iter()
        .find_map(|&(sc, hid, _)| (hid == hid_usage).then_some(sc))
}

fn hid_usage_label(hid_usage: u16, layout: &str) -> &'static str {
    if hid_usage == 0x64 {
        return match layout {
            "DE" | "FR" => "<|>",
            "UK" => "\\|",
            _ => "NonUsBackslash",
        };
    }
    if hid_usage == 0x89 && layout == "JP" {
        return "Yen";
    }
    EVDEV_HID_TABLE
        .iter()
        .find_map(|&(_, hid, label)| (hid == hid_usage).then_some(label))
        .unwrap_or("Unknown")
}
