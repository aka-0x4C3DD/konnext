//! Wake-on-LAN magic packet sender and OBS WebSocket v5 (`RFC 6455`) client.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use konnext_proto::phase4::WakeOnLanCommand;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpStream, UdpSocket};
use uuid::Uuid;

use crate::error::NetError;
use crate::net_guard::is_private_or_tailscale_ip;

pub const WOL_MAGIC_PACKET_BYTES: usize = 102;
pub const MAX_OBS_WS_FRAME_BYTES: usize = 1024 * 1024;
const MAX_HTTP_UPGRADE_HEADER_BYTES: usize = 16 * 1024;
const MAX_OBS_SCENE_NAME_BYTES: usize = 256;
const MAX_OBS_PASSWORD_BYTES: usize = 512;
const OBS_IO_TIMEOUT: Duration = Duration::from_secs(6);
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode `input` using standard RFC 4648 base64 with `=` padding.
#[must_use]
pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i + 3 <= input.len() {
        let n =
            (u32::from(input[i]) << 16) | (u32::from(input[i + 1]) << 8) | u32::from(input[i + 2]);
        out.push(char::from(B64_TABLE[((n >> 18) & 0x3F) as usize]));
        out.push(char::from(B64_TABLE[((n >> 12) & 0x3F) as usize]));
        out.push(char::from(B64_TABLE[((n >> 6) & 0x3F) as usize]));
        out.push(char::from(B64_TABLE[(n & 0x3F) as usize]));
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = u32::from(input[i]) << 16;
        out.push(char::from(B64_TABLE[((n >> 18) & 0x3F) as usize]));
        out.push(char::from(B64_TABLE[((n >> 12) & 0x3F) as usize]));
        out.push_str("==");
    } else if rem == 2 {
        let n = (u32::from(input[i]) << 16) | (u32::from(input[i + 1]) << 8);
        out.push(char::from(B64_TABLE[((n >> 18) & 0x3F) as usize]));
        out.push(char::from(B64_TABLE[((n >> 12) & 0x3F) as usize]));
        out.push(char::from(B64_TABLE[((n >> 6) & 0x3F) as usize]));
        out.push('=');
    }
    out
}

/// Decode standard RFC 4648 padded base64.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, NetError> {
    let trimmed = input.trim();
    if !trimmed.len().is_multiple_of(4) {
        return Err(NetError::Connection("invalid base64 length".to_string()));
    }
    let bytes = trimmed.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (idx, &b) in chunk.iter().enumerate() {
            vals[idx] = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' if idx >= 2 => {
                    pad += 1;
                    0
                }
                _ => {
                    return Err(NetError::Connection("invalid base64 character".to_string()));
                }
            };
        }
        if pad == 1 && chunk[3] != b'=' {
            return Err(NetError::Connection("malformed base64 padding".to_string()));
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

/// Pure-Rust RFC 3174 / FIPS 180-4 SHA-1 digest used exclusively for RFC 6455 `Sec-WebSocket-Accept`.
#[must_use]
pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            words[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }

        let [mut reg_a, mut reg_b, mut reg_c, mut reg_d, mut reg_e] = state;

        for (i, &word_i) in words.iter().enumerate() {
            let (round_fn, round_k) = match i {
                0..=19 => ((reg_b & reg_c) | ((!reg_b) & reg_d), 0x5A82_7999u32),
                20..=39 => (reg_b ^ reg_c ^ reg_d, 0x6ED9_EBA1u32),
                40..=59 => (
                    (reg_b & reg_c) | (reg_b & reg_d) | (reg_c & reg_d),
                    0x8F1B_BCDCu32,
                ),
                _ => (reg_b ^ reg_c ^ reg_d, 0xCA62_C1D6u32),
            };
            let temp = reg_a
                .rotate_left(5)
                .wrapping_add(round_fn)
                .wrapping_add(reg_e)
                .wrapping_add(round_k)
                .wrapping_add(word_i);
            reg_e = reg_d;
            reg_d = reg_c;
            reg_c = reg_b.rotate_left(30);
            reg_b = reg_a;
            reg_a = temp;
        }

        state[0] = state[0].wrapping_add(reg_a);
        state[1] = state[1].wrapping_add(reg_b);
        state[2] = state[2].wrapping_add(reg_c);
        state[3] = state[3].wrapping_add(reg_d);
        state[4] = state[4].wrapping_add(reg_e);
    }

    let mut out = [0u8; 20];
    for (slot, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *slot = word.to_be_bytes();
    }
    out
}

/// Compute the RFC 6455 `Sec-WebSocket-Accept` header value for `sec_websocket_key`.
#[must_use]
pub fn compute_ws_accept_key(sec_websocket_key: &str) -> String {
    let mut input = Vec::with_capacity(sec_websocket_key.len() + WS_GUID.len());
    input.extend_from_slice(sec_websocket_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    base64_encode(&sha1_digest(&input))
}

/// Compute OBS WebSocket v5 authentication token:
/// `secret = base64(sha256(password + salt))` -> `auth = base64(sha256(secret + challenge))`.
#[must_use]
pub fn compute_obs_ws_auth(password: &str, salt: &str, challenge: &str) -> String {
    let mut secret_hasher = Sha256::new();
    secret_hasher.update(password.as_bytes());
    secret_hasher.update(salt.as_bytes());
    let secret_b64 = base64_encode(&secret_hasher.finalize());

    let mut auth_hasher = Sha256::new();
    auth_hasher.update(secret_b64.as_bytes());
    auth_hasher.update(challenge.as_bytes());
    base64_encode(&auth_hasher.finalize())
}

/// Parse a colon- or hyphen-separated 6-octet IEEE 802 MAC address.
pub fn parse_mac_address(raw: &str) -> Result<[u8; 6], NetError> {
    let trimmed = raw.trim();
    let sep = if trimmed.contains(':') { ':' } else { '-' };
    let parts: Vec<&str> = trimmed.split(sep).collect();
    if parts.len() != 6 {
        return Err(NetError::Connect(
            "MAC address must contain 6 hex octets".into(),
        ));
    }
    let mut mac = [0u8; 6];
    for (slot, part) in mac.iter_mut().zip(parts) {
        if part.len() != 2 {
            return Err(NetError::Connect(
                "each MAC octet must be 2 hex digits".into(),
            ));
        }
        *slot = u8::from_str_radix(part, 16)
            .map_err(|_| NetError::Connect("invalid hex octet in MAC address".into()))?;
    }
    Ok(mac)
}

/// Validate `cmd` and construct its 102-byte IEEE Wake-on-LAN magic packet.
pub fn build_wol_magic_packet(
    cmd: &WakeOnLanCommand,
) -> Result<[u8; WOL_MAGIC_PACKET_BYTES], NetError> {
    cmd.validate()?;
    let mut packet = [0xFFu8; WOL_MAGIC_PACKET_BYTES];
    for chunk in packet[6..].as_chunks_mut::<6>().0 {
        chunk.copy_from_slice(&cmd.target_mac);
    }
    Ok(packet)
}

/// Send a validated 102-byte Wake-on-LAN magic packet over UDP to `destination`.
///
/// Enables `SO_BROADCAST` automatically for IPv4 broadcast targets (`255.255.255.255`
/// or `*.255`), and rejects public WAN / unspecified destinations.
pub async fn send_wol_magic_packet(
    cmd: &WakeOnLanCommand,
    destination: SocketAddr,
) -> Result<usize, NetError> {
    let packet = build_wol_magic_packet(cmd)?;
    if destination.port() == 0 {
        return Err(NetError::Connect(
            "Wake-on-LAN destination port must be > 0".into(),
        ));
    }
    let is_broadcast = is_ipv4_broadcast_target(destination.ip());
    if !is_wol_target_allowed(destination.ip(), is_broadcast) {
        return Err(NetError::AddressBlocked(destination.ip()));
    }

    let bind_addr: SocketAddr = match destination {
        SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), 0),
    };
    let socket = UdpSocket::bind(bind_addr).await?;
    if is_broadcast {
        socket.set_broadcast(true)?;
    }
    let sent = socket.send_to(&packet, destination).await?;
    Ok(sent)
}

fn is_ipv4_broadcast_target(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_broadcast() || (v4.octets()[3] == 255 && is_private_or_tailscale_ip(ip))
        }
        IpAddr::V6(_) => false,
    }
}

fn is_wol_target_allowed(ip: IpAddr, is_broadcast: bool) -> bool {
    if ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    is_private_or_tailscale_ip(ip) || is_broadcast
}

/// Supported OBS WebSocket v5 requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObsRequest {
    SetCurrentProgramScene { scene_name: String },
    ToggleStream,
    ToggleRecord,
    GetStreamStatus,
}

impl ObsRequest {
    fn validate(&self) -> Result<(), NetError> {
        if let Self::SetCurrentProgramScene { scene_name } = self {
            validate_non_ctrl(
                scene_name,
                MAX_OBS_SCENE_NAME_BYTES,
                false,
                "OBS scene name",
            )?;
        }
        Ok(())
    }

    fn wire_parts(&self) -> (&'static str, Option<serde_json::Value>) {
        match self {
            Self::SetCurrentProgramScene { scene_name } => (
                "SetCurrentProgramScene",
                Some(serde_json::json!({ "sceneName": scene_name })),
            ),
            Self::ToggleStream => ("ToggleStream", None),
            Self::ToggleRecord => ("ToggleRecord", None),
            Self::GetStreamStatus => ("GetStreamStatus", None),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsStreamStatus {
    pub output_active: bool,
    pub output_reconnecting: bool,
    pub output_timecode: String,
    pub output_duration_ms: u64,
    pub output_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsRequestOutcome {
    pub request_type: String,
    pub status_code: u64,
    pub output_active: Option<bool>,
    pub response_data: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame {
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// Write a single RFC 6455 WebSocket frame (`fin = true`).
pub async fn write_ws_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
    mask: bool,
) -> Result<(), NetError> {
    if payload.len() > MAX_OBS_WS_FRAME_BYTES {
        return Err(NetError::Connection(
            "WebSocket frame payload exceeds limit".into(),
        ));
    }

    let mut header = Vec::with_capacity(14);
    header.push(0x80 | (opcode & 0x0F));
    let mask_bit = if mask { 0x80u8 } else { 0x00u8 };
    let len = payload.len();
    if len <= 125 {
        let len_u8 = u8::try_from(len).unwrap_or(0);
        header.push(mask_bit | len_u8);
    } else if let Ok(len_u16) = u16::try_from(len) {
        header.push(mask_bit | 0x7E);
        header.extend_from_slice(&len_u16.to_be_bytes());
    } else {
        header.push(mask_bit | 0x7F);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }

    if mask {
        let mask_key = *Uuid::new_v4().as_bytes();
        let key = [mask_key[0], mask_key[1], mask_key[2], mask_key[3]];
        header.extend_from_slice(&key);
        writer.write_all(&header).await?;
        let mut masked = payload.to_vec();
        for (idx, b) in masked.iter_mut().enumerate() {
            *b ^= key[idx % 4];
        }
        writer.write_all(&masked).await?;
    } else {
        writer.write_all(&header).await?;
        writer.write_all(payload).await?;
    }
    writer.flush().await?;
    Ok(())
}

/// Read one complete RFC 6455 message (handling fragmented continuation frames and bounded size).
pub async fn read_ws_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    require_masked: bool,
) -> Result<WsFrame, NetError> {
    let mut assembled_opcode = None;
    let mut assembled_payload = Vec::new();

    loop {
        let (fin, opcode, masked, payload_len) = read_ws_frame_header(reader, buf).await?;
        if require_masked && !masked {
            return Err(NetError::Connection(
                "RFC 6455 client frame missing required mask".into(),
            ));
        }
        if payload_len > MAX_OBS_WS_FRAME_BYTES
            || assembled_payload.len().saturating_add(payload_len) > MAX_OBS_WS_FRAME_BYTES
        {
            return Err(NetError::Connection(
                "WebSocket frame exceeds maximum bounded size".into(),
            ));
        }
        let mask_key = if masked {
            let mut key = [0u8; 4];
            read_exact_buffered(reader, buf, &mut key).await?;
            Some(key)
        } else {
            None
        };
        let mut chunk = vec![0u8; payload_len];
        read_exact_buffered(reader, buf, &mut chunk).await?;
        if let Some(key) = mask_key {
            for (idx, b) in chunk.iter_mut().enumerate() {
                *b ^= key[idx % 4];
            }
        }

        // Control frames (Close/Ping/Pong) must not be fragmented and return directly.
        if (opcode & 0x08) != 0 {
            if !fin || payload_len > 125 {
                return Err(NetError::Connection(
                    "invalid fragmented or oversized WebSocket control frame".into(),
                ));
            }
            return Ok(WsFrame {
                opcode,
                payload: chunk,
            });
        }

        if opcode == 0x0 {
            if assembled_opcode.is_none() {
                return Err(NetError::Connection(
                    "unexpected WebSocket continuation frame".into(),
                ));
            }
        } else if assembled_opcode.is_some() {
            return Err(NetError::Connection(
                "interleaved WebSocket data opcode during fragmented message".into(),
            ));
        } else {
            assembled_opcode = Some(opcode);
        }

        assembled_payload.extend_from_slice(&chunk);
        if fin {
            return Ok(WsFrame {
                opcode: assembled_opcode.unwrap_or(opcode),
                payload: assembled_payload,
            });
        }
    }
}

async fn read_ws_frame_header<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<(bool, u8, bool, usize), NetError> {
    let mut h2 = [0u8; 2];
    read_exact_buffered(reader, buf, &mut h2).await?;
    let fin = (h2[0] & 0x80) != 0;
    let opcode = h2[0] & 0x0F;
    let masked = (h2[1] & 0x80) != 0;
    let len7 = h2[1] & 0x7F;
    let payload_len = match len7 {
        126 => {
            let mut ext = [0u8; 2];
            read_exact_buffered(reader, buf, &mut ext).await?;
            usize::from(u16::from_be_bytes(ext))
        }
        127 => {
            let mut ext = [0u8; 8];
            read_exact_buffered(reader, buf, &mut ext).await?;
            let raw = u64::from_be_bytes(ext);
            usize::try_from(raw).map_err(|_| {
                NetError::Connection("WebSocket frame length overflows usize".into())
            })?
        }
        small => usize::from(small),
    };
    Ok((fin, opcode, masked, payload_len))
}

async fn read_exact_buffered<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    out: &mut [u8],
) -> Result<(), NetError> {
    let needed = out.len();
    while buf.len() < needed {
        let mut tmp = [0u8; 2048];
        let n = reader.read(&mut tmp).await?;
        if n == 0 {
            return Err(NetError::Connection(
                "WebSocket peer closed connection unexpectedly".into(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    out.copy_from_slice(&buf[..needed]);
    buf.drain(..needed);
    Ok(())
}

#[derive(Debug, Deserialize)]
struct ObsMessageEnvelope {
    op: u8,
    d: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ObsHelloData {
    rpc_version: Option<u32>,
    authentication: Option<ObsHelloAuth>,
}

#[derive(Debug, Deserialize)]
struct ObsHelloAuth {
    challenge: String,
    salt: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ObsRequestResponseData {
    request_type: String,
    request_id: String,
    request_status: ObsRequestStatus,
    #[serde(default)]
    response_data: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct ObsRequestStatus {
    result: bool,
    code: u64,
    #[serde(default)]
    comment: Option<String>,
}

/// Real async RFC 6455 + OBS WebSocket v5 client.
pub struct ObsWsClient {
    stream: TcpStream,
    read_buf: Vec<u8>,
}

impl ObsWsClient {
    /// Connect to a local or LAN OBS WebSocket v5 endpoint, negotiate RFC 6455,
    /// and complete `Hello` (op 0) -> `Identify` (op 1) -> `Identified` (op 2).
    pub async fn connect(addr: SocketAddr, password: Option<&str>) -> Result<Self, NetError> {
        check_obs_target(addr)?;
        if let Some(pw) = password {
            validate_non_ctrl(pw, MAX_OBS_PASSWORD_BYTES, true, "OBS password")?;
        }

        let mut stream = tokio::time::timeout(OBS_IO_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| NetError::Connect("OBS WebSocket TCP connect timed out".into()))??;

        let nonce = *Uuid::new_v4().as_bytes();
        let ws_key = base64_encode(&nonce);
        let upgrade_req = format!(
            "GET / HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        tokio::time::timeout(OBS_IO_TIMEOUT, async {
            stream.write_all(upgrade_req.as_bytes()).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| NetError::Connect("OBS WebSocket upgrade write timed out".into()))??;

        let read_buf = tokio::time::timeout(
            OBS_IO_TIMEOUT,
            read_and_verify_upgrade_response(&mut stream, &ws_key),
        )
        .await
        .map_err(|_| NetError::Connect("OBS WebSocket upgrade response timed out".into()))??;

        let mut client = Self { stream, read_buf };
        client.perform_obs_identify(password).await?;
        Ok(client)
    }

    async fn perform_obs_identify(&mut self, password: Option<&str>) -> Result<(), NetError> {
        let hello_frame = self.read_next_text_frame().await?;
        let hello_env: ObsMessageEnvelope = serde_json::from_slice(&hello_frame)
            .map_err(|e| NetError::Connection(format!("invalid OBS Hello JSON: {e}")))?;
        if hello_env.op != 0 {
            return Err(NetError::Connection(format!(
                "expected OBS Hello op 0, got op {}",
                hello_env.op
            )));
        }
        let hello: ObsHelloData = serde_json::from_value(hello_env.d)
            .map_err(|e| NetError::Connection(format!("invalid OBS Hello payload: {e}")))?;

        let mut identify_d = serde_json::json!({
            "rpcVersion": hello.rpc_version.unwrap_or(1),
        });
        if let Some(auth_spec) = hello.authentication {
            let pw = password.ok_or_else(|| {
                NetError::Authentication("OBS WebSocket server requires a password".into())
            })?;
            let auth = compute_obs_ws_auth(pw, &auth_spec.salt, &auth_spec.challenge);
            identify_d["authentication"] = serde_json::Value::String(auth);
        }
        let identify = serde_json::json!({
            "op": 1,
            "d": identify_d,
        });
        self.write_text_json(&identify).await?;

        let ident_frame = match self.read_next_text_frame().await {
            Ok(bytes) => bytes,
            Err(NetError::Connection(msg)) => return Err(NetError::Authentication(msg)),
            Err(other) => return Err(other),
        };
        let ident_env: ObsMessageEnvelope = serde_json::from_slice(&ident_frame)
            .map_err(|e| NetError::Authentication(format!("invalid OBS Identified JSON: {e}")))?;
        if ident_env.op != 2 {
            return Err(NetError::Authentication(format!(
                "OBS Identify rejected (expected op 2, got op {})",
                ident_env.op
            )));
        }
        Ok(())
    }

    pub async fn send_request(&mut self, req: &ObsRequest) -> Result<ObsRequestOutcome, NetError> {
        req.validate()?;
        let (req_type, req_data) = req.wire_parts();
        let req_id = Uuid::new_v4().to_string();
        let mut d = serde_json::json!({
            "requestType": req_type,
            "requestId": req_id,
        });
        if let Some(data) = req_data {
            d["requestData"] = data;
        }
        let payload = serde_json::json!({
            "op": 6,
            "d": d,
        });
        self.write_text_json(&payload).await?;

        for _ in 0..64 {
            let text = self.read_next_text_frame().await?;
            let env: ObsMessageEnvelope = serde_json::from_slice(&text)
                .map_err(|e| NetError::Connection(format!("invalid OBS response JSON: {e}")))?;
            if env.op != 7 {
                continue;
            }
            let resp: ObsRequestResponseData = serde_json::from_value(env.d).map_err(|e| {
                NetError::Connection(format!("invalid RequestResponse payload: {e}"))
            })?;
            if resp.request_id != req_id {
                continue;
            }
            if !resp.request_status.result {
                let comment = resp
                    .request_status
                    .comment
                    .unwrap_or_else(|| "request rejected".into());
                return Err(NetError::Connection(format!(
                    "OBS {} failed (code {}): {comment}",
                    resp.request_type, resp.request_status.code
                )));
            }
            let output_active = resp
                .response_data
                .get("outputActive")
                .and_then(serde_json::Value::as_bool);
            return Ok(ObsRequestOutcome {
                request_type: resp.request_type,
                status_code: resp.request_status.code,
                output_active,
                response_data: resp.response_data,
            });
        }

        Err(NetError::Connection(
            "exceeded frame limit waiting for OBS RequestResponse".into(),
        ))
    }

    pub async fn set_current_program_scene(&mut self, scene_name: &str) -> Result<(), NetError> {
        let _ = self
            .send_request(&ObsRequest::SetCurrentProgramScene {
                scene_name: scene_name.to_string(),
            })
            .await?;
        Ok(())
    }

    pub async fn toggle_stream(&mut self) -> Result<bool, NetError> {
        let out = self.send_request(&ObsRequest::ToggleStream).await?;
        Ok(out.output_active.unwrap_or(false))
    }

    pub async fn toggle_record(&mut self) -> Result<bool, NetError> {
        let out = self.send_request(&ObsRequest::ToggleRecord).await?;
        Ok(out.output_active.unwrap_or(false))
    }

    pub async fn get_stream_status(&mut self) -> Result<ObsStreamStatus, NetError> {
        let out = self.send_request(&ObsRequest::GetStreamStatus).await?;
        let d = &out.response_data;
        Ok(ObsStreamStatus {
            output_active: d
                .get("outputActive")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            output_reconnecting: d
                .get("outputReconnecting")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            output_timecode: d
                .get("outputTimecode")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("00:00:00.000")
                .to_string(),
            output_duration_ms: d
                .get("outputDuration")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
            output_bytes: d
                .get("outputBytes")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        })
    }

    pub async fn close(mut self) -> Result<(), NetError> {
        tokio::time::timeout(
            OBS_IO_TIMEOUT,
            write_ws_frame(&mut self.stream, 0x8, &1000u16.to_be_bytes(), true),
        )
        .await
        .map_err(|_| NetError::Connection("OBS WebSocket close timed out".into()))??;
        let _ = self.stream.shutdown().await;
        Ok(())
    }

    async fn write_text_json(&mut self, value: &serde_json::Value) -> Result<(), NetError> {
        let raw = serde_json::to_vec(value)
            .map_err(|e| NetError::Connection(format!("failed to encode OBS JSON: {e}")))?;
        tokio::time::timeout(
            OBS_IO_TIMEOUT,
            write_ws_frame(&mut self.stream, 0x1, &raw, true),
        )
        .await
        .map_err(|_| NetError::Connection("OBS WebSocket write timed out".into()))?
    }

    async fn read_next_text_frame(&mut self) -> Result<Vec<u8>, NetError> {
        loop {
            let frame = tokio::time::timeout(
                OBS_IO_TIMEOUT,
                read_ws_frame(&mut self.stream, &mut self.read_buf, false),
            )
            .await
            .map_err(|_| NetError::Connection("OBS WebSocket read timed out".into()))??;

            match frame.opcode {
                0x1 => return Ok(frame.payload),
                0x9 => {
                    tokio::time::timeout(
                        OBS_IO_TIMEOUT,
                        write_ws_frame(&mut self.stream, 0xA, &frame.payload, true),
                    )
                    .await
                    .map_err(|_| NetError::Connection("OBS WebSocket pong timed out".into()))??;
                }
                0xA => {}
                0x8 => {
                    let close_code = if frame.payload.len() >= 2 {
                        u16::from_be_bytes([frame.payload[0], frame.payload[1]])
                    } else {
                        1000
                    };
                    return Err(NetError::Connection(format!(
                        "OBS WebSocket closed by server (code {close_code})"
                    )));
                }
                other => {
                    return Err(NetError::Connection(format!(
                        "unexpected OBS WebSocket opcode 0x{other:02x}"
                    )));
                }
            }
        }
    }
}

async fn read_and_verify_upgrade_response(
    stream: &mut TcpStream,
    ws_key: &str,
) -> Result<Vec<u8>, NetError> {
    let mut raw = Vec::new();
    let header_end = loop {
        if let Some(pos) = find_header_end(&raw) {
            break pos;
        }
        if raw.len() >= MAX_HTTP_UPGRADE_HEADER_BYTES {
            return Err(NetError::Connect(
                "OBS WebSocket HTTP upgrade response exceeded size limit".into(),
            ));
        }
        let mut chunk = [0u8; 1024];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(NetError::Connect(
                "OBS WebSocket closed during HTTP upgrade".into(),
            ));
        }
        raw.extend_from_slice(&chunk[..n]);
    };

    let header_bytes = &raw[..header_end];
    let header_text = std::str::from_utf8(header_bytes).map_err(|_| {
        NetError::Connect("OBS WebSocket upgrade headers are not valid UTF-8".into())
    })?;
    let mut lines = header_text.split("\r\n");
    let status = lines.next().unwrap_or_default();
    if !status.contains(" 101 ") {
        return Err(NetError::Connect(format!(
            "OBS WebSocket handshake rejected: {status}"
        )));
    }

    let mut has_upgrade = false;
    let mut has_connection = false;
    let mut accept_header = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "upgrade" if val.eq_ignore_ascii_case("websocket") => has_upgrade = true,
                "connection"
                    if val
                        .split(',')
                        .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade")) =>
                {
                    has_connection = true;
                }
                "sec-websocket-accept" => accept_header = Some(val.to_string()),
                _ => {}
            }
        }
    }

    if !has_upgrade || !has_connection {
        return Err(NetError::Connect(
            "OBS WebSocket upgrade response missing Upgrade/Connection headers".into(),
        ));
    }
    let expected_accept = compute_ws_accept_key(ws_key);
    let Some(got_accept) = accept_header else {
        return Err(NetError::Connect(
            "OBS WebSocket upgrade response missing Sec-WebSocket-Accept".into(),
        ));
    };
    if got_accept.len() != expected_accept.len()
        || !bool::from(got_accept.as_bytes().ct_eq(expected_accept.as_bytes()))
    {
        return Err(NetError::Connect(
            "OBS WebSocket Sec-WebSocket-Accept mismatch".into(),
        ));
    }

    Ok(raw[header_end + 4..].to_vec())
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn check_obs_target(addr: SocketAddr) -> Result<(), NetError> {
    if addr.port() == 0 {
        return Err(NetError::Connect("OBS WebSocket port must be > 0".into()));
    }
    if !is_private_or_tailscale_ip(addr.ip()) {
        return Err(NetError::AddressBlocked(addr.ip()));
    }
    Ok(())
}

fn validate_non_ctrl(
    s: &str,
    max_len: usize,
    allow_empty: bool,
    label: &str,
) -> Result<(), NetError> {
    if (!allow_empty && s.is_empty()) || s.len() > max_len || s.chars().any(char::is_control) {
        return Err(NetError::Connection(format!(
            "{label} empty, oversized, or contains control characters"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt as _, BufReader};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn wol_broadcast_detection_and_base64_errors() {
        assert!(is_ipv4_broadcast_target(IpAddr::V4(Ipv4Addr::BROADCAST)));
        assert!(is_ipv4_broadcast_target(IpAddr::V4(Ipv4Addr::new(
            192, 168, 1, 255
        ))));
        assert!(!is_ipv4_broadcast_target(IpAddr::V4(Ipv4Addr::new(
            8, 8, 8, 255
        ))));
        assert!(!is_wol_target_allowed(
            IpAddr::V4(Ipv4Addr::new(8, 8, 8, 255)),
            false
        ));
        assert!(is_wol_target_allowed(IpAddr::V4(Ipv4Addr::BROADCAST), true));
        assert!(!is_ipv4_broadcast_target(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_ipv4_broadcast_target(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("ab=c").is_err());
        assert!(base64_decode("ab!d").is_err());
    }

    #[tokio::test]
    async fn obs_ws_client_handles_no_auth_ping_and_async_events() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(tcp);
            let mut sec_key = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("sec-websocket-key")
                {
                    sec_key = v.trim().to_string();
                }
            }
            let accept = compute_ws_accept_key(&sec_key);
            let mut stream = reader.into_inner();
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).await.unwrap();

            let hello = serde_json::json!({
                "op": 0,
                "d": { "obsWebSocketVersion": "5.4.2", "rpcVersion": 1 }
            });
            write_ws_frame(&mut stream, 0x1, hello.to_string().as_bytes(), false)
                .await
                .unwrap();

            let mut buf = Vec::new();
            let ident = read_ws_frame(&mut stream, &mut buf, true).await.unwrap();
            let ident_val: serde_json::Value = serde_json::from_slice(&ident.payload).unwrap();
            assert_eq!(ident_val["op"], 1);
            assert!(ident_val["d"].get("authentication").is_none());

            let identified = serde_json::json!({
                "op": 2,
                "d": { "negotiatedRpcVersion": 1 }
            });
            write_ws_frame(&mut stream, 0x1, identified.to_string().as_bytes(), false)
                .await
                .unwrap();

            let req = read_ws_frame(&mut stream, &mut buf, true).await.unwrap();
            let req_val: serde_json::Value = serde_json::from_slice(&req.payload).unwrap();
            let req_id = req_val["d"]["requestId"].as_str().unwrap();

            // Send Ping + unsolicited Event (op 5) before RequestResponse (op 7).
            write_ws_frame(&mut stream, 0x9, b"hb", false)
                .await
                .unwrap();
            let pong = read_ws_frame(&mut stream, &mut buf, true).await.unwrap();
            assert_eq!(pong.opcode, 0xA);
            assert_eq!(pong.payload, b"hb");

            let event = serde_json::json!({
                "op": 5,
                "d": { "eventType": "CurrentProgramSceneChanged", "eventData": {} }
            });
            write_ws_frame(&mut stream, 0x1, event.to_string().as_bytes(), false)
                .await
                .unwrap();

            let reply = serde_json::json!({
                "op": 7,
                "d": {
                    "requestType": "GetStreamStatus",
                    "requestId": req_id,
                    "requestStatus": { "result": true, "code": 100 },
                    "responseData": {
                        "outputActive": false,
                        "outputReconnecting": false,
                        "outputTimecode": "00:00:00.000",
                        "outputDuration": 0,
                        "outputBytes": 0
                    }
                }
            });
            write_ws_frame(&mut stream, 0x1, reply.to_string().as_bytes(), false)
                .await
                .unwrap();

            let close = read_ws_frame(&mut stream, &mut buf, true).await.unwrap();
            assert_eq!(close.opcode, 0x8);
            let _ = write_ws_frame(&mut stream, 0x8, &1000u16.to_be_bytes(), false).await;
        });

        let mut client = ObsWsClient::connect(addr, None).await.unwrap();
        let status = client.get_stream_status().await.unwrap();
        assert!(!status.output_active);
        client.close().await.unwrap();
        server.await.unwrap();
    }
}
