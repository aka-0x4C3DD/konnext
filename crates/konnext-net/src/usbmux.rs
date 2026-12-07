//! `usbmuxd` v1 binary+plist protocol client and wired iPhone screen/touch relay framing.

use std::fmt::{self, Write as _};
use std::io;
use std::net::SocketAddr;
#[cfg(not(unix))]
use std::net::{IpAddr, Ipv4Addr};
#[cfg(unix)]
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::{Context, Poll};

use konnext_proto::mobile::PhoneTouchEvent;
use konnext_proto::phase4::IphoneUsbSessionOffer;
use konnext_proto::screen::{MAX_FRAME_PAYLOAD_BYTES, ScreenFrameMeta};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::error::NetError;

pub const DEFAULT_USBMUX_TCP_PORT: u16 = 27015;
pub const USBMUX_UNIX_SOCKET_PATH: &str = "/var/run/usbmuxd";
pub const USBMUX_PROTOCOL_VERSION: u32 = 1;
pub const USBMUX_MESSAGE_PLIST: u32 = 8;
pub const MAX_USBMUX_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_USB_RELAY_FRAME_BYTES: usize = (MAX_FRAME_PAYLOAD_BYTES as usize) + 4096;

/// Deterministically hash a raw Apple `UDID` string with `BLAKE3`.
#[must_use]
pub fn hash_udid(udid: &str) -> [u8; 32] {
    *blake3::hash(udid.as_bytes()).as_bytes()
}

/// Convert a host-order TCP port into the `usbmuxd` big-endian integer representation (`htons`).
#[must_use]
pub const fn port_to_usbmux_be(host_port: u16) -> u16 {
    host_port.to_be()
}

/// Convert a `usbmuxd` `PortNumber` integer back into a host-order TCP port (`ntohs`).
#[must_use]
pub const fn usbmux_be_to_port(port_be: u16) -> u16 {
    u16::from_be(port_be)
}

/// Endpoint for connecting to `usbmuxd` (`/var/run/usbmuxd` on Unix or `127.0.0.1:27015` on Windows/TCP).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbmuxEndpoint {
    #[cfg(unix)]
    Unix(PathBuf),
    Tcp(SocketAddr),
}

impl Default for UsbmuxEndpoint {
    fn default() -> Self {
        #[cfg(unix)]
        {
            Self::Unix(PathBuf::from(USBMUX_UNIX_SOCKET_PATH))
        }
        #[cfg(not(unix))]
        {
            Self::Tcp(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                DEFAULT_USBMUX_TCP_PORT,
            ))
        }
    }
}

impl UsbmuxEndpoint {
    /// Validate that TCP endpoints target loopback and Unix paths are non-empty.
    pub fn validate(&self) -> Result<(), NetError> {
        match self {
            #[cfg(unix)]
            Self::Unix(path) => {
                if path.as_os_str().is_empty() {
                    return Err(NetError::UnsafePath(
                        "empty usbmuxd Unix socket path".into(),
                    ));
                }
                Ok(())
            }
            Self::Tcp(addr) => {
                if !addr.ip().is_loopback() {
                    return Err(NetError::AddressBlocked(addr.ip()));
                }
                if addr.port() == 0 {
                    return Err(NetError::UsbAdb("usbmuxd TCP port must be non-zero".into()));
                }
                Ok(())
            }
        }
    }

    async fn connect(&self) -> Result<UsbmuxStream, NetError> {
        self.validate()?;
        match self {
            #[cfg(unix)]
            Self::Unix(path) => {
                let stream = UnixStream::connect(path).await?;
                Ok(UsbmuxStream::Unix(stream))
            }
            Self::Tcp(addr) => {
                let stream = TcpStream::connect(addr).await?;
                Ok(UsbmuxStream::Tcp(stream))
            }
        }
    }
}

/// Transport stream over either Unix socket or loopback TCP.
pub enum UsbmuxStream {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl fmt::Debug for UsbmuxStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(unix)]
            Self::Unix(_) => f.write_str("UsbmuxStream::Unix(..)"),
            Self::Tcp(s) => f
                .debug_tuple("UsbmuxStream::Tcp")
                .field(&s.peer_addr().ok())
                .finish(),
        }
    }
}

impl AsyncRead for UsbmuxStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tcp(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for UsbmuxStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tcp(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_flush(cx),
            Self::Tcp(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tcp(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// Connection type reported by `usbmuxd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbmuxConnectionType {
    Usb,
    Network,
    Other(String),
}

/// Connected Apple device entry without storing or exposing raw `UDID` strings.
#[derive(Clone, PartialEq, Eq)]
pub struct UsbmuxDeviceInfo {
    pub device_id: u32,
    pub udid_hash: [u8; 32],
    pub connection_type: UsbmuxConnectionType,
    pub product_id: Option<u16>,
    pub location_id: Option<u32>,
    pub device_name: Option<String>,
    pub ios_version: Option<String>,
}

impl fmt::Debug for UsbmuxDeviceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut hash_prefix = String::with_capacity(16);
        for b in &self.udid_hash[..8] {
            let _ = write!(hash_prefix, "{b:02x}");
        }
        f.debug_struct("UsbmuxDeviceInfo")
            .field("device_id", &self.device_id)
            .field("udid_hash_prefix", &hash_prefix)
            .field("connection_type", &self.connection_type)
            .field("product_id", &self.product_id)
            .field("location_id", &self.location_id)
            .field("device_name", &self.device_name)
            .field("ios_version", &self.ios_version)
            .finish()
    }
}

/// Event yielded by [`UsbmuxEventStream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbmuxEvent {
    Attached(UsbmuxDeviceInfo),
    Detached { device_id: u32 },
}

/// Build a validated [`IphoneUsbSessionOffer`] from a [`UsbmuxDeviceInfo`].
pub fn device_to_session_offer(
    device: &UsbmuxDeviceInfo,
    tunnel_port: u16,
    touch_enabled: bool,
) -> Result<IphoneUsbSessionOffer, NetError> {
    let offer = IphoneUsbSessionOffer {
        session_id: Uuid::new_v4(),
        udid_hash: device.udid_hash,
        device_name: device
            .device_name
            .clone()
            .unwrap_or_else(|| format!("iPhone #{}", device.device_id)),
        ios_version: device
            .ios_version
            .clone()
            .unwrap_or_else(|| "iOS".to_string()),
        tunnel_port,
        touch_enabled,
    };
    offer.validate()?;
    Ok(offer)
}

/// Minimal Apple XML property list value tree for `usbmuxd` v1 packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlistValue {
    Dict(Vec<(String, PlistValue)>),
    Array(Vec<PlistValue>),
    String(String),
    Integer(i64),
    Bool(bool),
}

impl PlistValue {
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Dict(pairs) => pairs.iter().find_map(|(k, v)| (k == key).then_some(v)),
            _ => None,
        }
    }

    #[must_use]
    pub fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Self::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    #[must_use]
    pub fn get_int(&self, key: &str) -> Option<i64> {
        match self.get(key) {
            Some(Self::Integer(n)) => Some(*n),
            _ => None,
        }
    }

    /// Encode as Apple XML plist document bytes.
    #[must_use]
    pub fn to_xml_bytes(&self) -> Vec<u8> {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n",
        );
        self.write_xml(&mut out);
        out.push_str("\n</plist>\n");
        out.into_bytes()
    }

    fn write_xml(&self, out: &mut String) {
        match self {
            Self::Dict(entries) => {
                out.push_str("<dict>");
                for (k, v) in entries {
                    out.push_str("<key>");
                    push_xml_escaped(out, k);
                    out.push_str("</key>");
                    v.write_xml(out);
                }
                out.push_str("</dict>");
            }
            Self::Array(items) => {
                out.push_str("<array>");
                for item in items {
                    item.write_xml(out);
                }
                out.push_str("</array>");
            }
            Self::String(s) => {
                out.push_str("<string>");
                push_xml_escaped(out, s);
                out.push_str("</string>");
            }
            Self::Integer(n) => {
                let _ = write!(out, "<integer>{n}</integer>");
            }
            Self::Bool(b) => {
                out.push_str(if *b { "<true/>" } else { "<false/>" });
            }
        }
    }

    /// Parse an Apple XML plist document into [`PlistValue`].
    pub fn from_xml_bytes(bytes: &[u8]) -> Result<Self, NetError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| NetError::UsbAdb("non-UTF8 usbmuxd plist payload".into()))?;
        let start = text
            .find("<plist")
            .and_then(|idx| text[idx..].find('>').map(|end| idx + end + 1))
            .unwrap_or(0);
        let mut parser = XmlPlistParser {
            src: text,
            pos: start,
        };
        parser.skip_ws_and_comments();
        parser.parse_value()
    }
}

fn push_xml_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
}

fn unescape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';') {
            let entity = &after[1..semi];
            match entity {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ => {
                    out.push_str(&after[..=semi]);
                }
            }
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = &rest[amp + 1..];
        }
    }
    out.push_str(rest);
    out
}

struct XmlPlistParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> XmlPlistParser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            let trimmed_len = self.rest().trim_start().len();
            self.pos = self.src.len() - trimmed_len;
            if self.rest().starts_with("<!--")
                && let Some(end) = self.rest().find("-->")
            {
                self.pos += end + 3;
                continue;
            }
            break;
        }
    }

    fn read_tag_open(&mut self) -> Result<&'a str, NetError> {
        self.skip_ws_and_comments();
        let rest = self.rest();
        if !rest.starts_with('<') {
            return Err(NetError::UsbAdb("expected XML tag in plist".into()));
        }
        let close = rest
            .find('>')
            .ok_or_else(|| NetError::UsbAdb("unterminated XML tag in plist".into()))?;
        let inner = &rest[1..close];
        self.pos += close + 1;
        Ok(inner.trim())
    }

    fn read_text_until_close(&mut self, closing_tag: &str) -> Result<String, NetError> {
        let end = self
            .rest()
            .find(closing_tag)
            .ok_or_else(|| NetError::UsbAdb(format!("missing {closing_tag} in plist")))?;
        let text = unescape_xml(&self.rest()[..end]);
        self.pos += end + closing_tag.len();
        Ok(text)
    }

    fn parse_value(&mut self) -> Result<PlistValue, NetError> {
        self.parse_value_with_depth(0)
    }

    fn parse_value_with_depth(&mut self, depth: usize) -> Result<PlistValue, NetError> {
        const MAX_PLIST_NESTING_DEPTH: usize = 64;
        if depth > MAX_PLIST_NESTING_DEPTH {
            return Err(NetError::UsbAdb(
                "XML plist exceeds maximum nesting depth".into(),
            ));
        }
        let tag = self.read_tag_open()?;
        match tag {
            "dict" => {
                let mut pairs = Vec::new();
                loop {
                    self.skip_ws_and_comments();
                    if self.rest().starts_with("</dict>") {
                        self.pos += "</dict>".len();
                        break;
                    }
                    let key_tag = self.read_tag_open()?;
                    if key_tag != "key" {
                        return Err(NetError::UsbAdb("expected <key> inside <dict>".into()));
                    }
                    let key = self.read_text_until_close("</key>")?;
                    let val = self.parse_value_with_depth(depth + 1)?;
                    pairs.push((key, val));
                }
                Ok(PlistValue::Dict(pairs))
            }
            "dict/" => Ok(PlistValue::Dict(Vec::new())),
            "array" => {
                let mut items = Vec::new();
                loop {
                    self.skip_ws_and_comments();
                    if self.rest().starts_with("</array>") {
                        self.pos += "</array>".len();
                        break;
                    }
                    items.push(self.parse_value_with_depth(depth + 1)?);
                }
                Ok(PlistValue::Array(items))
            }
            "array/" => Ok(PlistValue::Array(Vec::new())),
            "string" => Ok(PlistValue::String(self.read_text_until_close("</string>")?)),
            "string/" => Ok(PlistValue::String(String::new())),
            "integer" => {
                let txt = self.read_text_until_close("</integer>")?;
                let parsed = txt
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| NetError::UsbAdb("invalid integer in plist".into()))?;
                Ok(PlistValue::Integer(parsed))
            }
            "true/" | "true /" => Ok(PlistValue::Bool(true)),
            "false/" | "false /" => Ok(PlistValue::Bool(false)),
            "data" => Ok(PlistValue::String(self.read_text_until_close("</data>")?)),
            other => Err(NetError::UsbAdb(format!("unsupported plist tag <{other}>"))),
        }
    }
}

/// Read a single `usbmuxd` v1 binary+plist frame (`16-byte LE header + XML plist`).
pub async fn read_usbmux_packet<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<(u32, u32, u32, PlistValue), NetError> {
    let mut hdr = [0u8; 16];
    reader.read_exact(&mut hdr).await?;
    let length = usize::try_from(u32::from_le_bytes(hdr[0..4].try_into().unwrap_or([0; 4])))
        .map_err(|_| NetError::UsbAdb("invalid usbmux length".into()))?;
    let version = u32::from_le_bytes(hdr[4..8].try_into().unwrap_or([0; 4]));
    let message = u32::from_le_bytes(hdr[8..12].try_into().unwrap_or([0; 4]));
    let tag = u32::from_le_bytes(hdr[12..16].try_into().unwrap_or([0; 4]));

    if !(16..=MAX_USBMUX_FRAME_BYTES).contains(&length) {
        return Err(NetError::UsbAdb(
            "usbmux packet length out of bounds".into(),
        ));
    }
    let payload_len = length - 16;
    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload).await?;
    let plist = PlistValue::from_xml_bytes(&payload)?;
    Ok((version, message, tag, plist))
}

/// Write a `usbmuxd` v1 binary+plist frame (`length, version=1, message=8, tag`).
pub async fn write_usbmux_packet<W: AsyncWrite + Unpin>(
    writer: &mut W,
    tag: u32,
    plist: &PlistValue,
) -> Result<(), NetError> {
    let body = plist.to_xml_bytes();
    let total_len = 16 + body.len();
    if total_len > MAX_USBMUX_FRAME_BYTES {
        return Err(NetError::UsbAdb("usbmux packet exceeds 1 MiB cap".into()));
    }
    let len_u32 = u32::try_from(total_len)
        .map_err(|_| NetError::UsbAdb("usbmux packet length overflow".into()))?;
    let mut hdr = [0u8; 16];
    hdr[0..4].copy_from_slice(&len_u32.to_le_bytes());
    hdr[4..8].copy_from_slice(&USBMUX_PROTOCOL_VERSION.to_le_bytes());
    hdr[8..12].copy_from_slice(&USBMUX_MESSAGE_PLIST.to_le_bytes());
    hdr[12..16].copy_from_slice(&tag.to_le_bytes());
    writer.write_all(&hdr).await?;
    writer.write_all(&body).await?;
    writer.flush().await?;
    Ok(())
}

fn parse_device_entry(dict: &PlistValue) -> Option<UsbmuxDeviceInfo> {
    let props = dict.get("Properties").unwrap_or(dict);
    let device_id_i64 = dict
        .get_int("DeviceID")
        .or_else(|| props.get_int("DeviceID"))?;
    let device_id = u32::try_from(device_id_i64).ok()?;
    let serial = props.get_str("SerialNumber")?;
    let udid_hash = hash_udid(serial);
    let connection_type = match props.get_str("ConnectionType") {
        Some("USB") | None => UsbmuxConnectionType::Usb,
        Some("Network") => UsbmuxConnectionType::Network,
        Some(other) => UsbmuxConnectionType::Other(other.to_string()),
    };
    let product_id = props
        .get_int("ProductID")
        .and_then(|v| u16::try_from(v).ok());
    let location_id = props
        .get_int("LocationID")
        .and_then(|v| u32::try_from(v).ok());
    let device_name = props
        .get_str("DeviceName")
        .or_else(|| props.get_str("ProductName"))
        .map(str::to_string);
    let ios_version = props.get_str("iOSVersion").map(str::to_string);

    Some(UsbmuxDeviceInfo {
        device_id,
        udid_hash,
        connection_type,
        product_id,
        location_id,
        device_name,
        ios_version,
    })
}

fn check_result_plist(plist: &PlistValue) -> Result<(), NetError> {
    if plist.get_str("MessageType") == Some("Result")
        && let Some(code) = plist.get_int("Number")
        && code != 0
    {
        return Err(NetError::UsbAdb(format!("usbmuxd returned Result={code}")));
    }
    Ok(())
}

/// Async `usbmuxd` v1 client.
#[derive(Debug)]
pub struct UsbmuxClient {
    endpoint: UsbmuxEndpoint,
    next_tag: AtomicU32,
}

impl UsbmuxClient {
    /// Construct a client targeting `endpoint` (Unix socket or loopback TCP).
    pub fn new(endpoint: UsbmuxEndpoint) -> Result<Self, NetError> {
        endpoint.validate()?;
        Ok(Self {
            endpoint,
            next_tag: AtomicU32::new(1),
        })
    }

    fn alloc_tag(&self) -> u32 {
        self.next_tag.fetch_add(1, Ordering::Relaxed)
    }

    /// Query attached Apple devices via `ListDevices` (raw `UDID`s are immediately `BLAKE3`-hashed).
    pub async fn list_devices(&self) -> Result<Vec<UsbmuxDeviceInfo>, NetError> {
        let mut stream = self.endpoint.connect().await?;
        let tag = self.alloc_tag();
        let req = PlistValue::Dict(vec![
            (
                "MessageType".into(),
                PlistValue::String("ListDevices".into()),
            ),
            (
                "ClientVersionString".into(),
                PlistValue::String("konnext-usbmux".into()),
            ),
            ("ProgName".into(), PlistValue::String("Konnext".into())),
            ("kLibUSBMuxVersion".into(), PlistValue::Integer(3)),
        ]);
        write_usbmux_packet(&mut stream, tag, &req).await?;
        let (ver, msg, reply_tag, plist) = read_usbmux_packet(&mut stream).await?;
        if ver != USBMUX_PROTOCOL_VERSION || msg != USBMUX_MESSAGE_PLIST || reply_tag != tag {
            return Err(NetError::UsbAdb(
                "unexpected usbmuxd ListDevices header".into(),
            ));
        }
        check_result_plist(&plist)?;
        let Some(PlistValue::Array(items)) = plist.get("DeviceList") else {
            return Err(NetError::UsbAdb(
                "usbmuxd ListDevices missing DeviceList".into(),
            ));
        };
        Ok(items.iter().filter_map(parse_device_entry).collect())
    }

    /// Connect to `host_port` (encoded big-endian per Apple `usbmuxd`) on `device_id` and return the raw relay tunnel stream.
    pub async fn connect_port(
        &self,
        device_id: u32,
        host_port: u16,
    ) -> Result<UsbmuxStream, NetError> {
        if host_port == 0 {
            return Err(NetError::UsbAdb(
                "usbmuxd target port must be non-zero".into(),
            ));
        }
        let mut stream = self.endpoint.connect().await?;
        let tag = self.alloc_tag();
        let port_be = port_to_usbmux_be(host_port);
        let req = PlistValue::Dict(vec![
            ("MessageType".into(), PlistValue::String("Connect".into())),
            (
                "ClientVersionString".into(),
                PlistValue::String("konnext-usbmux".into()),
            ),
            ("ProgName".into(), PlistValue::String("Konnext".into())),
            ("kLibUSBMuxVersion".into(), PlistValue::Integer(3)),
            ("DeviceID".into(), PlistValue::Integer(i64::from(device_id))),
            ("PortNumber".into(), PlistValue::Integer(i64::from(port_be))),
        ]);
        write_usbmux_packet(&mut stream, tag, &req).await?;
        let (ver, msg, reply_tag, plist) = read_usbmux_packet(&mut stream).await?;
        if ver != USBMUX_PROTOCOL_VERSION || msg != USBMUX_MESSAGE_PLIST || reply_tag != tag {
            return Err(NetError::UsbAdb("unexpected usbmuxd Connect header".into()));
        }
        check_result_plist(&plist)?;
        Ok(stream)
    }

    /// Open a persistent `usbmuxd` `Listen` stream yielding attach/detach notifications.
    pub async fn usbmux_listen(&self) -> Result<UsbmuxEventStream, NetError> {
        let mut stream = self.endpoint.connect().await?;
        let tag = self.alloc_tag();
        let req = PlistValue::Dict(vec![
            ("MessageType".into(), PlistValue::String("Listen".into())),
            (
                "ClientVersionString".into(),
                PlistValue::String("konnext-usbmux".into()),
            ),
            ("ProgName".into(), PlistValue::String("Konnext".into())),
            ("kLibUSBMuxVersion".into(), PlistValue::Integer(3)),
        ]);
        write_usbmux_packet(&mut stream, tag, &req).await?;
        let (ver, msg, reply_tag, plist) = read_usbmux_packet(&mut stream).await?;
        if ver != USBMUX_PROTOCOL_VERSION || msg != USBMUX_MESSAGE_PLIST || reply_tag != tag {
            return Err(NetError::UsbAdb("unexpected usbmuxd Listen header".into()));
        }
        check_result_plist(&plist)?;
        Ok(UsbmuxEventStream { stream })
    }
}

/// Active `usbmuxd` event listener stream.
#[derive(Debug)]
pub struct UsbmuxEventStream {
    stream: UsbmuxStream,
}

impl UsbmuxEventStream {
    /// Wait for the next device attach or detach event (`Ok(None)` on clean EOF).
    pub async fn next_event(&mut self) -> Result<Option<UsbmuxEvent>, NetError> {
        loop {
            match read_usbmux_packet(&mut self.stream).await {
                Ok((_, _, _, plist)) => match plist.get_str("MessageType") {
                    Some("Attached") => {
                        if let Some(info) = parse_device_entry(&plist) {
                            return Ok(Some(UsbmuxEvent::Attached(info)));
                        }
                    }
                    Some("Detached") => {
                        if let Some(id) = plist
                            .get_int("DeviceID")
                            .and_then(|v| u32::try_from(v).ok())
                        {
                            return Ok(Some(UsbmuxEvent::Detached { device_id: id }));
                        }
                    }
                    _ => {}
                },
                Err(NetError::Io(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(err) => return Err(err),
            }
        }
    }
}

/// Bounded length-prefixed relay message carrying wired iPhone screen frames and touch events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UsbRelayMessage {
    ScreenFrame {
        meta: ScreenFrameMeta,
        payload: Vec<u8>,
    },
    TouchEvent(PhoneTouchEvent),
    KeepAlive(u64),
}

impl UsbRelayMessage {
    /// Validate screen frame integrity (`BLAKE3` + bounds) or touch coordinates.
    pub fn validate(&self) -> Result<(), NetError> {
        match self {
            Self::ScreenFrame { meta, payload } => {
                meta.validate()?;
                if payload.len() != meta.payload_len as usize {
                    return Err(NetError::IntegrityMismatch);
                }
                let actual = *blake3::hash(payload).as_bytes();
                if !bool::from(actual.ct_eq(&meta.blake3_hash)) {
                    return Err(NetError::IntegrityMismatch);
                }
                Ok(())
            }
            Self::TouchEvent(ev) => Ok(ev.validate()?),
            Self::KeepAlive(_) => Ok(()),
        }
    }

    /// Encode with a 4-byte big-endian length prefix (`<= MAX_USB_RELAY_FRAME_BYTES`).
    pub fn encode_framed(&self) -> Result<Vec<u8>, NetError> {
        self.validate()?;
        let body = postcard::to_allocvec(self).map_err(konnext_proto::error::ProtoError::from)?;
        if body.is_empty() || body.len() > MAX_USB_RELAY_FRAME_BYTES {
            return Err(NetError::UsbAdb("USB relay frame exceeds size cap".into()));
        }
        let len_u32 = u32::try_from(body.len())
            .map_err(|_| NetError::UsbAdb("USB relay frame length overflow".into()))?;
        let mut out = Vec::with_capacity(4 + body.len());
        out.extend_from_slice(&len_u32.to_be_bytes());
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Read and validate a 4-byte length-prefixed relay message from any `AsyncRead`.
    pub async fn read_framed<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Self, NetError> {
        let mut len_buf = [0u8; 4];
        reader.read_exact(&mut len_buf).await?;
        let len = usize::try_from(u32::from_be_bytes(len_buf))
            .map_err(|_| NetError::UsbAdb("invalid USB relay frame length".into()))?;
        if len == 0 || len > MAX_USB_RELAY_FRAME_BYTES {
            return Err(NetError::UsbAdb(
                "USB relay frame size out of bounds".into(),
            ));
        }
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body).await?;
        let msg: Self =
            postcard::from_bytes(&body).map_err(konnext_proto::error::ProtoError::from)?;
        msg.validate()?;
        Ok(msg)
    }
}

/// Handle for a running wired iPhone screen+touch relay over a [`UsbmuxStream`].
#[derive(Debug)]
pub struct IphoneUsbRelayHandle {
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl IphoneUsbRelayHandle {
    pub async fn shutdown(self) -> Result<(), NetError> {
        let _ = self.shutdown_tx.send(true);
        self.task
            .await
            .map_err(|e| NetError::Connection(format!("USB relay task join error: {e}")))
    }
}

/// Spawn a bidirectional relay forwarding wired iPhone screen frames out and mesh touch events in.
#[must_use]
pub fn spawn_usb_mesh_relay(
    stream: UsbmuxStream,
    mut touch_rx: mpsc::Receiver<PhoneTouchEvent>,
    frame_tx: mpsc::Sender<(ScreenFrameMeta, Vec<u8>)>,
) -> IphoneUsbRelayHandle {
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        let (mut reader, mut writer) = tokio::io::split(stream);
        let mut rx_shutdown = shutdown_rx.clone();

        let read_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = rx_shutdown.changed() => {
                        if changed.is_err() || *rx_shutdown.borrow() {
                            break;
                        }
                    }
                    msg = UsbRelayMessage::read_framed(&mut reader) => {
                        let Ok(msg) = msg else {
                            break;
                        };
                        if let UsbRelayMessage::ScreenFrame { meta, payload } = msg
                            && frame_tx.send((meta, payload)).await.is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });

        loop {
            tokio::select! {
                biased;
                maybe_touch = touch_rx.recv() => {
                    let Some(touch) = maybe_touch else {
                        break;
                    };
                    let Ok(bytes) = UsbRelayMessage::TouchEvent(touch).encode_framed() else {
                        continue;
                    };
                    if writer.write_all(&bytes).await.is_err() || writer.flush().await.is_err() {
                        break;
                    }
                }
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        while let Ok(touch) = touch_rx.try_recv() {
                            if let Ok(bytes) = UsbRelayMessage::TouchEvent(touch).encode_framed()
                                && writer.write_all(&bytes).await.is_err()
                            {
                                break;
                            }
                        }
                        let _ = writer.flush().await;
                        break;
                    }
                }
            }
        }
        let _ = writer.shutdown().await;

        read_task.abort();
        let _ = read_task.await;
    });

    IphoneUsbRelayHandle { shutdown_tx, task }
}
