use std::net::{IpAddr, Ipv4Addr, SocketAddr};
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::time::Duration;

use konnext_net::airplay::{
    AIRPLAY_MDNS_SERVICE_TYPE, AirPlayMediaFrame, AirPlayReceiver, AirPlayReceiverConfig,
    RAOP_MDNS_SERVICE_TYPE, RTP_PAYLOAD_TYPE_H264, RTP_PAYLOAD_TYPE_PCM, build_rtp_packet,
};
use konnext_net::error::NetError;
use konnext_net::mount_servers::MountToken;
use konnext_net::smb_server::{
    CreateDisposition, CreateOptions, SMB2_CMD_CLOSE, SMB2_CMD_CREATE, SMB2_CMD_ECHO,
    SMB2_CMD_LOGOFF, SMB2_CMD_NEGOTIATE, SMB2_CMD_QUERY_DIRECTORY, SMB2_CMD_QUERY_INFO,
    SMB2_CMD_READ, SMB2_CMD_SESSION_SETUP, SMB2_CMD_SET_INFO, SMB2_CMD_TREE_CONNECT,
    SMB2_CMD_TREE_DISCONNECT, SMB2_CMD_WRITE, SMB2_HEADER_LEN, STATUS_ACCESS_DENIED,
    STATUS_BAD_NETWORK_NAME, STATUS_LOGON_FAILURE, STATUS_NO_MORE_FILES,
    STATUS_OBJECT_NAME_INVALID, STATUS_SUCCESS, SmbServer, SmbServerConfig,
    build_ntlmssp_authenticate, build_ntlmssp_negotiate, build_simple_auth_blob,
    encode_netbios_smb2_frame, read_netbios_smb2_frame, write_netbios_smb2_frame,
};
use konnext_net::usbmux::{
    PlistValue, USBMUX_MESSAGE_PLIST, USBMUX_PROTOCOL_VERSION, UsbRelayMessage, UsbmuxClient,
    UsbmuxConnectionType, UsbmuxEndpoint, UsbmuxEvent, device_to_session_offer, hash_udid,
    port_to_usbmux_be, read_usbmux_packet, spawn_usb_mesh_relay, write_usbmux_packet,
};
use konnext_platform::shared_root::SharedRoot;
use konnext_proto::mobile::PhoneTouchEvent;
use konnext_proto::screen::{FrameFormat, ScreenFrameMeta, ScreenSource};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use uuid::Uuid;

async fn send_http_or_rtsp(stream: &mut TcpStream, req: &str) -> (u16, String, Vec<u8>) {
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf))
            .await
            .expect("timeout waiting for RTSP/HTTP header")
            .expect("read RTSP/HTTP response");
        assert!(n > 0, "unexpected EOF reading RTSP/HTTP header");
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = std::str::from_utf8(&raw[..header_end]).unwrap().to_string();
    let status_code = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .expect("valid status code");
    let content_len = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.eq_ignore_ascii_case("Content-Length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while raw.len() < header_end + content_len {
        let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf))
            .await
            .expect("timeout reading body")
            .expect("read body");
        assert!(n > 0, "unexpected EOF reading body");
        raw.extend_from_slice(&buf[..n]);
    }
    let body = raw[header_end..header_end + content_len].to_vec();
    (status_code, head, body)
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

async fn airplay_handshake_and_pin(
    conn: &mut TcpStream,
    handle: &konnext_net::airplay::AirPlayReceiverHandle,
) -> String {
    let (code, head, _) = send_http_or_rtsp(
        conn,
        "OPTIONS * RTSP/1.0\r\nCSeq: 1\r\nUser-Agent: AirPlay/700.1\r\n\r\n",
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(header_value(&head, "CSeq"), Some("1"));
    assert!(header_value(&head, "Public").is_some_and(|p| p.contains("SETUP")));

    let (code, _, body) = send_http_or_rtsp(
        conn,
        "GET /info HTTP/1.1\r\nHost: localhost\r\nCSeq: 2\r\n\r\n",
    )
    .await;
    assert_eq!(code, 200);
    let info_json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(info_json["pin_required"], true);
    assert_eq!(info_json["name"], "Konnext Desk Receiver");

    // SETUP before PIN verify must be rejected with 401
    let (code, _, _) = send_http_or_rtsp(
        conn,
        "SETUP rtsp://127.0.0.1/stream/video RTSP/1.0\r\nCSeq: 3\r\nTransport: RTP/AVP/UDP;unicast;mode=screen\r\n\r\n",
    )
    .await;
    assert_eq!(code, 401);

    // Pair PIN flow: wrong PIN rejected, valid PIN accepted
    let (code, _, _) = send_http_or_rtsp(
        conn,
        "POST /pair-pin-start HTTP/1.1\r\nHost: localhost\r\nCSeq: 4\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert_eq!(code, 200);

    let wrong_body = br#"{"pin":"0000"}"#;
    let wrong_req = format!(
        "POST /pair-pin-verify HTTP/1.1\r\nHost: localhost\r\nCSeq: 5\r\nContent-Length: {}\r\n\r\n{}",
        wrong_body.len(),
        std::str::from_utf8(wrong_body).unwrap()
    );
    assert_eq!(send_http_or_rtsp(conn, &wrong_req).await.0, 401);

    let good_body = br#"{"pin":"4829"}"#;
    let good_req = format!(
        "POST /pair-pin-verify HTTP/1.1\r\nHost: localhost\r\nCSeq: 6\r\nContent-Length: {}\r\n\r\n{}",
        good_body.len(),
        std::str::from_utf8(good_body).unwrap()
    );
    assert_eq!(send_http_or_rtsp(conn, &good_req).await.0, 200);

    let (code, head, _) = send_http_or_rtsp(
        conn,
        "SETUP rtsp://127.0.0.1/stream/video RTSP/1.0\r\nCSeq: 7\r\nX-Apple-Device-Name: iPhone-Test\r\nTransport: RTP/AVP/UDP;unicast;mode=screen\r\n\r\n",
    )
    .await;
    assert_eq!(code, 200);
    let session = header_value(&head, "Session")
        .expect("Session header")
        .to_string();
    let video_port: u16 = header_value(&head, "X-Konnext-Video-Port")
        .unwrap()
        .parse()
        .unwrap();
    let audio_port: u16 = header_value(&head, "X-Konnext-Audio-Port")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(video_port, handle.video_rtp_addr().port());
    assert_eq!(audio_port, handle.audio_rtp_addr().port());

    let record_req =
        format!("RECORD rtsp://127.0.0.1/stream RTSP/1.0\r\nCSeq: 8\r\nSession: {session}\r\n\r\n");
    assert_eq!(send_http_or_rtsp(conn, &record_req).await.0, 200);
    session
}

async fn airplay_verify_rtp_and_toggle(
    handle: &konnext_net::airplay::AirPlayReceiverHandle,
    frames_rx: &mut mpsc::Receiver<AirPlayMediaFrame>,
    conn: &mut TcpStream,
    session: &str,
) {
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let h264_nal = vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x80, 0x1E];
    let video_rtp = build_rtp_packet(
        RTP_PAYLOAD_TYPE_H264,
        true,
        10,
        90_000,
        0xCAFE_BABE,
        &h264_nal,
    );
    udp.send_to(&video_rtp, handle.video_rtp_addr())
        .await
        .unwrap();

    let pcm_samples = vec![0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    let audio_rtp = build_rtp_packet(
        RTP_PAYLOAD_TYPE_PCM,
        false,
        20,
        44_100,
        0xDEAD_BEEF,
        &pcm_samples,
    );
    udp.send_to(&audio_rtp, handle.audio_rtp_addr())
        .await
        .unwrap();

    let mut saw_video = false;
    let mut saw_audio = false;
    for _ in 0..2 {
        let frame = tokio::time::timeout(Duration::from_secs(3), frames_rx.recv())
            .await
            .expect("timeout receiving AirPlayMediaFrame")
            .expect("frame channel closed");
        match frame {
            AirPlayMediaFrame::VideoH264 {
                ssrc,
                seq,
                marker,
                payload,
                ..
            } => {
                assert_eq!(ssrc, 0xCAFE_BABE);
                assert_eq!(seq, 10);
                assert!(marker);
                assert_eq!(payload, h264_nal);
                saw_video = true;
            }
            AirPlayMediaFrame::AudioPcm {
                ssrc, seq, payload, ..
            } => {
                assert_eq!(ssrc, 0xDEAD_BEEF);
                assert_eq!(seq, 20);
                assert_eq!(payload, pcm_samples);
                saw_audio = true;
            }
        }
    }
    assert!(saw_video && saw_audio);
    let stats = handle.stats();
    assert_eq!(stats.video_frames_rx, 1);
    assert_eq!(stats.audio_frames_rx, 1);

    handle.set_enabled(false);
    assert!(!handle.status().active);
    assert!(!handle.status().mirroring_active);
    let (code, _, _) = send_http_or_rtsp(conn, "OPTIONS * RTSP/1.0\r\nCSeq: 9\r\n\r\n").await;
    assert_eq!(code, 403);
    udp.send_to(&video_rtp, handle.video_rtp_addr())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(handle.stats().video_frames_rx, 1);

    handle.set_enabled(true);
    let mut raop_conn = TcpStream::connect(handle.raop_addr()).await.unwrap();
    let (code, _, _) =
        send_http_or_rtsp(&mut raop_conn, "OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n").await;
    assert_eq!(code, 200);

    let td_req = format!(
        "TEARDOWN rtsp://127.0.0.1/stream RTSP/1.0\r\nCSeq: 10\r\nSession: {session}\r\n\r\n"
    );
    assert_eq!(send_http_or_rtsp(conn, &td_req).await.0, 200);
    assert!(!handle.status().mirroring_active);
}

#[tokio::test]
async fn airplay_receiver_rtsp_pin_toggle_mdns_and_rtp_video_audio_e2e() {
    let public_ip = IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8));
    let blocked = AirPlayReceiverConfig::new("Public-Bad", public_ip);
    assert!(matches!(
        AirPlayReceiver::start(blocked).await,
        Err(NetError::AddressBlocked(ip)) if ip == public_ip
    ));

    let bad_pin_cfg =
        AirPlayReceiverConfig::new("Bad-Pin", IpAddr::V4(Ipv4Addr::LOCALHOST)).with_pin("12ab");
    assert!(AirPlayReceiver::start(bad_pin_cfg).await.is_err());

    let cfg = AirPlayReceiverConfig::new("Konnext Desk Receiver", IpAddr::V4(Ipv4Addr::LOCALHOST))
        .with_pin("4829")
        .with_audio_enabled(true);
    let dbg_cfg = format!("{cfg:?}");
    assert!(
        !dbg_cfg.contains("4829"),
        "pairing PIN must not appear in Debug: {dbg_cfg}"
    );

    let (handle, mut frames_rx) = AirPlayReceiver::start(cfg).await.expect("start airplay");
    let st = handle.status();
    assert!(st.active);
    assert_eq!(st.receiver_name, "Konnext Desk Receiver");
    assert!(st.airplay_port > 0 && st.raop_port > 0);
    assert!(st.audio_enabled && !st.mirroring_active);
    st.validate().expect("valid AirPlayReceiverStatus");

    let (airplay_rec, raop_rec) = handle.mdns_records();
    assert_eq!(airplay_rec.service_type, AIRPLAY_MDNS_SERVICE_TYPE);
    assert_eq!(raop_rec.service_type, RAOP_MDNS_SERVICE_TYPE);
    assert!(
        airplay_rec
            .txt
            .iter()
            .any(|(k, v)| k == "pw" && v == "true")
    );
    assert!(raop_rec.txt.iter().any(|(k, v)| k == "tp" && v == "UDP"));

    let mut conn = TcpStream::connect(handle.airplay_addr()).await.unwrap();
    let session = airplay_handshake_and_pin(&mut conn, &handle).await;

    let live = handle.status();
    assert!(live.mirroring_active);
    assert_eq!(live.client_name.as_deref(), Some("iPhone-Test"));

    airplay_verify_rtp_and_toggle(&handle, &mut frames_rx, &mut conn, &session).await;
    handle.shutdown().await.expect("clean airplay shutdown");
}

fn smb2_req_header(cmd: u16, msg_id: u64, session_id: u64, tree_id: u32) -> [u8; SMB2_HEADER_LEN] {
    let mut h = [0u8; SMB2_HEADER_LEN];
    h[0..4].copy_from_slice(b"\xFESMB");
    h[4..6].copy_from_slice(&64u16.to_le_bytes());
    h[12..14].copy_from_slice(&cmd.to_le_bytes());
    h[14..16].copy_from_slice(&1u16.to_le_bytes());
    h[24..32].copy_from_slice(&msg_id.to_le_bytes());
    h[36..40].copy_from_slice(&tree_id.to_le_bytes());
    h[40..48].copy_from_slice(&session_id.to_le_bytes());
    h
}

fn smb2_resp_status(frame: &[u8]) -> u32 {
    u32::from_le_bytes(frame[8..12].try_into().unwrap())
}

fn smb2_resp_session_id(frame: &[u8]) -> u64 {
    u64::from_le_bytes(frame[40..48].try_into().unwrap())
}

fn smb2_resp_tree_id(frame: &[u8]) -> u32 {
    u32::from_le_bytes(frame[36..40].try_into().unwrap())
}

fn encode_utf16le(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

async fn smb2_roundtrip(
    stream: &mut TcpStream,
    cmd: u16,
    msg_id: u64,
    session_id: u64,
    tree_id: u32,
    body: &[u8],
) -> Vec<u8> {
    let hdr = smb2_req_header(cmd, msg_id, session_id, tree_id);
    let frame = encode_netbios_smb2_frame(&hdr, body).unwrap();
    write_netbios_smb2_frame(stream, &frame).await.unwrap();
    read_netbios_smb2_frame(stream).await.unwrap()
}

fn build_smb2_negotiate_body() -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&36u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes()); // 2 dialects
    b.extend_from_slice(&1u16.to_le_bytes()); // security mode
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&[0x11u8; 16]); // ClientGuid
    b.extend_from_slice(&0u64.to_le_bytes());
    b.extend_from_slice(&0x0210u16.to_le_bytes()); // SMB 2.1
    b.extend_from_slice(&0x0300u16.to_le_bytes()); // SMB 3.0
    b
}

fn build_smb2_session_setup_body(security_blob: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&25u16.to_le_bytes());
    b.push(0);
    b.push(1);
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&(64u16 + 24).to_le_bytes());
    b.extend_from_slice(&u16::try_from(security_blob.len()).unwrap().to_le_bytes());
    b.extend_from_slice(&0u64.to_le_bytes());
    b.extend_from_slice(security_blob);
    b
}

fn build_smb2_tree_connect_body(path_utf16_target: &str) -> Vec<u8> {
    let path_bytes = encode_utf16le(path_utf16_target);
    let mut b = Vec::new();
    b.extend_from_slice(&9u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&(64u16 + 8).to_le_bytes());
    b.extend_from_slice(&u16::try_from(path_bytes.len()).unwrap().to_le_bytes());
    b.extend_from_slice(&path_bytes);
    b
}

fn build_smb2_create_body(
    desired_access: u32,
    disposition: u32,
    options: u32,
    rel_smb_path: &str,
) -> Vec<u8> {
    let name_bytes = encode_utf16le(rel_smb_path);
    let mut b = Vec::new();
    b.extend_from_slice(&57u16.to_le_bytes()); // StructureSize
    b.push(0); // SecurityFlags
    b.push(0); // RequestedOplockLevel
    b.extend_from_slice(&2u32.to_le_bytes()); // ImpersonationLevel
    b.extend_from_slice(&0u64.to_le_bytes()); // SmbCreateFlags
    b.extend_from_slice(&0u64.to_le_bytes()); // Reserved
    b.extend_from_slice(&desired_access.to_le_bytes());
    b.extend_from_slice(&0x80u32.to_le_bytes()); // FileAttributes (NORMAL)
    b.extend_from_slice(&7u32.to_le_bytes()); // ShareAccess (RWD)
    b.extend_from_slice(&disposition.to_le_bytes());
    b.extend_from_slice(&options.to_le_bytes());
    b.extend_from_slice(&(64u16 + 56).to_le_bytes()); // NameOffset
    b.extend_from_slice(&u16::try_from(name_bytes.len()).unwrap().to_le_bytes()); // NameLength
    b.extend_from_slice(&0u32.to_le_bytes()); // CreateContextsOffset
    b.extend_from_slice(&0u32.to_le_bytes()); // CreateContextsLength
    b.extend_from_slice(&name_bytes);
    b
}

fn parse_create_file_id(resp: &[u8]) -> [u8; 16] {
    resp[64 + 64..64 + 80].try_into().unwrap()
}

fn build_smb2_close_body(file_id: [u8; 16]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&file_id);
    b
}

fn build_smb2_write_body(file_id: [u8; 16], offset: u64, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&49u16.to_le_bytes());
    b.extend_from_slice(&(64u16 + 48).to_le_bytes()); // DataOffset
    b.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    b.extend_from_slice(&offset.to_le_bytes());
    b.extend_from_slice(&file_id);
    b.extend_from_slice(&0u32.to_le_bytes()); // Channel
    b.extend_from_slice(&0u32.to_le_bytes()); // RemainingBytes
    b.extend_from_slice(&0u16.to_le_bytes()); // WriteChannelInfoOffset
    b.extend_from_slice(&0u16.to_le_bytes()); // WriteChannelInfoLength
    b.extend_from_slice(&0u32.to_le_bytes()); // Flags
    b.extend_from_slice(data);
    b
}

fn build_smb2_read_body(file_id: [u8; 16], offset: u64, len: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&49u16.to_le_bytes());
    b.push(0); // Padding
    b.push(0); // Flags
    b.extend_from_slice(&len.to_le_bytes());
    b.extend_from_slice(&offset.to_le_bytes());
    b.extend_from_slice(&file_id);
    b.extend_from_slice(&1u32.to_le_bytes()); // MinimumCount
    b.extend_from_slice(&0u32.to_le_bytes()); // Channel
    b.extend_from_slice(&0u32.to_le_bytes()); // RemainingBytes
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b
}

fn build_smb2_query_dir_body_with_opts(
    file_id: [u8; 16],
    flags: u8,
    pattern: &str,
    max_out: u32,
) -> Vec<u8> {
    let pat = encode_utf16le(pattern);
    let mut b = Vec::new();
    b.extend_from_slice(&33u16.to_le_bytes());
    b.push(3); // FileBothDirectoryInformation
    b.push(flags);
    b.extend_from_slice(&0u32.to_le_bytes()); // FileIndex
    b.extend_from_slice(&file_id);
    b.extend_from_slice(&(64u16 + 32).to_le_bytes());
    b.extend_from_slice(&u16::try_from(pat.len()).unwrap().to_le_bytes());
    b.extend_from_slice(&max_out.to_le_bytes());
    b.extend_from_slice(&pat);
    b
}

fn build_smb2_query_dir_body(file_id: [u8; 16], pattern: &str) -> Vec<u8> {
    build_smb2_query_dir_body_with_opts(file_id, 1, pattern, 65_536)
}

fn build_smb2_query_info_body(file_id: [u8; 16], info_type: u8, info_class: u8) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&41u16.to_le_bytes());
    b.push(info_type);
    b.push(info_class);
    b.extend_from_slice(&4096u32.to_le_bytes()); // OutputBufferLength
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&file_id);
    b
}

fn build_smb2_set_info_disposition_body(file_id: [u8; 16], delete_pending: bool) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&33u16.to_le_bytes());
    b.push(1); // SMB2_0_INFO_FILE
    b.push(13); // FileDispositionInformation
    b.extend_from_slice(&1u32.to_le_bytes()); // BufferLength
    b.extend_from_slice(&(64u16 + 32).to_le_bytes()); // BufferOffset
    b.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    b.extend_from_slice(&0u32.to_le_bytes()); // AdditionalInformation
    b.extend_from_slice(&file_id);
    b.push(u8::from(delete_pending));
    b
}

#[cfg(target_os = "linux")]
fn linux_trash_contains(unique_name: &str) -> bool {
    let mut roots = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(xdg).join("Trash").join("files"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("Trash")
                .join("files"),
        );
    }
    if let Ok(entries) = std::fs::read_dir("/tmp") {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(".Trash") {
                roots.push(entry.path().join("files"));
            }
        }
    }
    roots.into_iter().any(|dir| {
        std::fs::read_dir(dir).is_ok_and(|iter| {
            iter.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(unique_name))
        })
    })
}

async fn smb2_verify_auth_and_ntlmssp(addr: SocketAddr, token: &MountToken) {
    let mut bad_sock = TcpStream::connect(addr).await.unwrap();
    let neg = smb2_roundtrip(
        &mut bad_sock,
        SMB2_CMD_NEGOTIATE,
        1,
        0,
        0,
        &build_smb2_negotiate_body(),
    )
    .await;
    assert_eq!(smb2_resp_status(&neg), STATUS_SUCCESS);

    let anon = smb2_roundtrip(
        &mut bad_sock,
        SMB2_CMD_SESSION_SETUP,
        2,
        0,
        0,
        &build_smb2_session_setup_body(b""),
    )
    .await;
    assert_eq!(smb2_resp_status(&anon), STATUS_LOGON_FAILURE);

    let wrong_blob = build_simple_auth_blob("konnext", "wrong-secret");
    let wrong_setup = smb2_roundtrip(
        &mut bad_sock,
        SMB2_CMD_SESSION_SETUP,
        3,
        0,
        0,
        &build_smb2_session_setup_body(&wrong_blob),
    )
    .await;
    assert_eq!(smb2_resp_status(&wrong_setup), STATUS_LOGON_FAILURE);

    let ntlm_neg = build_ntlmssp_negotiate();
    let challenge_resp = smb2_roundtrip(
        &mut bad_sock,
        SMB2_CMD_SESSION_SETUP,
        4,
        0,
        0,
        &build_smb2_session_setup_body(&ntlm_neg),
    )
    .await;
    let pending_session = smb2_resp_session_id(&challenge_resp);
    assert_ne!(pending_session, 0);
    let ntlm_auth = build_ntlmssp_authenticate("konnext", token.as_str().as_bytes());
    let ok_ntlm = smb2_roundtrip(
        &mut bad_sock,
        SMB2_CMD_SESSION_SETUP,
        5,
        pending_session,
        0,
        &build_smb2_session_setup_body(&ntlm_auth),
    )
    .await;
    assert_eq!(smb2_resp_status(&ok_ntlm), STATUS_SUCCESS);

    let echo = smb2_roundtrip(
        &mut bad_sock,
        SMB2_CMD_ECHO,
        6,
        pending_session,
        0,
        &[4, 0, 0, 0],
    )
    .await;
    assert_eq!(smb2_resp_status(&echo), STATUS_SUCCESS);
    let logoff = smb2_roundtrip(
        &mut bad_sock,
        SMB2_CMD_LOGOFF,
        7,
        pending_session,
        0,
        &[4, 0, 0, 0],
    )
    .await;
    assert_eq!(smb2_resp_status(&logoff), STATUS_SUCCESS);
}

async fn smb2_connect_tree(addr: SocketAddr, token: &MountToken) -> (TcpStream, u64, u32) {
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let neg = smb2_roundtrip(
        &mut sock,
        SMB2_CMD_NEGOTIATE,
        1,
        0,
        0,
        &build_smb2_negotiate_body(),
    )
    .await;
    assert_eq!(smb2_resp_status(&neg), STATUS_SUCCESS);

    let auth_blob = build_simple_auth_blob("konnext", token.as_str());
    let setup = smb2_roundtrip(
        &mut sock,
        SMB2_CMD_SESSION_SETUP,
        2,
        0,
        0,
        &build_smb2_session_setup_body(&auth_blob),
    )
    .await;
    assert_eq!(smb2_resp_status(&setup), STATUS_SUCCESS);
    let session_id = smb2_resp_session_id(&setup);

    let bad_tc = smb2_roundtrip(
        &mut sock,
        SMB2_CMD_TREE_CONNECT,
        3,
        session_id,
        0,
        &build_smb2_tree_connect_body("\\\\127.0.0.1\\WrongShare"),
    )
    .await;
    assert_eq!(smb2_resp_status(&bad_tc), STATUS_BAD_NETWORK_NAME);

    let tc = smb2_roundtrip(
        &mut sock,
        SMB2_CMD_TREE_CONNECT,
        4,
        session_id,
        0,
        &build_smb2_tree_connect_body("\\\\127.0.0.1\\KonnextShare"),
    )
    .await;
    assert_eq!(smb2_resp_status(&tc), STATUS_SUCCESS);
    let tree_id = smb2_resp_tree_id(&tc);
    (sock, session_id, tree_id)
}

async fn smb2_verify_dir_and_escapes(sock: &mut TcpStream, session_id: u64, tree_id: u32) {
    let root_create = smb2_roundtrip(
        sock,
        SMB2_CMD_CREATE,
        5,
        session_id,
        tree_id,
        &build_smb2_create_body(
            0x0012_0089,
            CreateDisposition::Open as u32,
            CreateOptions::DIRECTORY_FILE,
            "",
        ),
    )
    .await;
    assert_eq!(smb2_resp_status(&root_create), STATUS_SUCCESS);
    let root_fid = parse_create_file_id(&root_create);

    let qdir = smb2_roundtrip(
        sock,
        SMB2_CMD_QUERY_DIRECTORY,
        6,
        session_id,
        tree_id,
        &build_smb2_query_dir_body(root_fid, "*"),
    )
    .await;
    assert_eq!(smb2_resp_status(&qdir), STATUS_SUCCESS);
    let qdir_utf8ish = String::from_utf8_lossy(&qdir);
    assert!(qdir_utf8ish.contains("r\0e\0a\0d\0m\0e\0.\0t\0x\0t\0"));
    assert!(!qdir_utf8ish.contains("s\0y\0m\0_\0e\0s\0c\0a\0p\0e\0"));

    let qinfo_fs = smb2_roundtrip(
        sock,
        SMB2_CMD_QUERY_INFO,
        7,
        session_id,
        tree_id,
        &build_smb2_query_info_body(root_fid, 2, 5),
    )
    .await;
    assert_eq!(smb2_resp_status(&qinfo_fs), STATUS_SUCCESS);

    let close_root = smb2_roundtrip(
        sock,
        SMB2_CMD_CLOSE,
        8,
        session_id,
        tree_id,
        &build_smb2_close_body(root_fid),
    )
    .await;
    assert_eq!(smb2_resp_status(&close_root), STATUS_SUCCESS);

    for bad_path in [
        "..\\outside.txt",
        "../outside.txt",
        "sub\\..\\..\\outside.txt",
    ] {
        let trav = smb2_roundtrip(
            sock,
            SMB2_CMD_CREATE,
            9,
            session_id,
            tree_id,
            &build_smb2_create_body(0x0012_0089, CreateDisposition::Open as u32, 0, bad_path),
        )
        .await;
        assert_eq!(smb2_resp_status(&trav), STATUS_OBJECT_NAME_INVALID);
    }
    #[cfg(unix)]
    {
        let sym = smb2_roundtrip(
            sock,
            SMB2_CMD_CREATE,
            10,
            session_id,
            tree_id,
            &build_smb2_create_body(0x0012_0089, CreateDisposition::Open as u32, 0, "sym_escape"),
        )
        .await;
        assert_eq!(smb2_resp_status(&sym), STATUS_ACCESS_DENIED);
    }
}

async fn smb2_verify_file_write_read(
    sock: &mut TcpStream,
    session_id: u64,
    tree_id: u32,
    share_path: &std::path::Path,
) {
    let create_new = smb2_roundtrip(
        sock,
        SMB2_CMD_CREATE,
        11,
        session_id,
        tree_id,
        &build_smb2_create_body(
            0x001F_01FF,
            CreateDisposition::Create as u32,
            CreateOptions::NON_DIRECTORY_FILE,
            "ios-notes.txt",
        ),
    )
    .await;
    assert_eq!(smb2_resp_status(&create_new), STATUS_SUCCESS);
    let fid = parse_create_file_id(&create_new);

    let payload = b"hello from iOS Files SMB3 client";
    let wr = smb2_roundtrip(
        sock,
        SMB2_CMD_WRITE,
        12,
        session_id,
        tree_id,
        &build_smb2_write_body(fid, 0, payload),
    )
    .await;
    assert_eq!(smb2_resp_status(&wr), STATUS_SUCCESS);

    let rd = smb2_roundtrip(
        sock,
        SMB2_CMD_READ,
        13,
        session_id,
        tree_id,
        &build_smb2_read_body(fid, 0, 64),
    )
    .await;
    assert_eq!(smb2_resp_status(&rd), STATUS_SUCCESS);
    let data_len = u32::from_le_bytes(rd[64 + 4..64 + 8].try_into().unwrap()) as usize;
    assert_eq!(&rd[80..80 + data_len], payload);

    let cl = smb2_roundtrip(
        sock,
        SMB2_CMD_CLOSE,
        14,
        session_id,
        tree_id,
        &build_smb2_close_body(fid),
    )
    .await;
    assert_eq!(smb2_resp_status(&cl), STATUS_SUCCESS);
    assert_eq!(
        std::fs::read(share_path.join("ios-notes.txt")).unwrap(),
        payload
    );
}

async fn smb2_verify_trash_deletes(
    sock: &mut TcpStream,
    session_id: u64,
    tree_id: u32,
    share_path: &std::path::Path,
    trash_target_1: &str,
    trash_target_2: &str,
) {
    // Delete via FILE_DELETE_ON_CLOSE -> moves to Trash!
    let del1 = smb2_roundtrip(
        sock,
        SMB2_CMD_CREATE,
        15,
        session_id,
        tree_id,
        &build_smb2_create_body(
            0x0001_0000,
            CreateDisposition::Open as u32,
            CreateOptions::DELETE_ON_CLOSE,
            trash_target_1,
        ),
    )
    .await;
    assert_eq!(smb2_resp_status(&del1), STATUS_SUCCESS);
    let del1_fid = parse_create_file_id(&del1);
    let cl_del1 = smb2_roundtrip(
        sock,
        SMB2_CMD_CLOSE,
        16,
        session_id,
        tree_id,
        &build_smb2_close_body(del1_fid),
    )
    .await;
    assert_eq!(smb2_resp_status(&cl_del1), STATUS_SUCCESS);
    assert!(!share_path.join(trash_target_1).exists());
    #[cfg(target_os = "linux")]
    assert!(linux_trash_contains(trash_target_1));

    // Delete via SET_INFO(FileDispositionInformation) -> CLOSE -> moves to Trash!
    let del2 = smb2_roundtrip(
        sock,
        SMB2_CMD_CREATE,
        17,
        session_id,
        tree_id,
        &build_smb2_create_body(
            0x0001_0080,
            CreateDisposition::Open as u32,
            0,
            trash_target_2,
        ),
    )
    .await;
    assert_eq!(smb2_resp_status(&del2), STATUS_SUCCESS);
    let del2_fid = parse_create_file_id(&del2);
    let set_disp = smb2_roundtrip(
        sock,
        SMB2_CMD_SET_INFO,
        18,
        session_id,
        tree_id,
        &build_smb2_set_info_disposition_body(del2_fid, true),
    )
    .await;
    assert_eq!(smb2_resp_status(&set_disp), STATUS_SUCCESS);
    let cl_del2 = smb2_roundtrip(
        sock,
        SMB2_CMD_CLOSE,
        19,
        session_id,
        tree_id,
        &build_smb2_close_body(del2_fid),
    )
    .await;
    assert_eq!(smb2_resp_status(&cl_del2), STATUS_SUCCESS);
    assert!(!share_path.join(trash_target_2).exists());
    #[cfg(target_os = "linux")]
    assert!(linux_trash_contains(trash_target_2));

    let tdisc = smb2_roundtrip(
        sock,
        SMB2_CMD_TREE_DISCONNECT,
        20,
        session_id,
        tree_id,
        &[4, 0, 0, 0],
    )
    .await;
    assert_eq!(smb2_resp_status(&tdisc), STATUS_SUCCESS);
}

async fn smb2_verify_readonly_enforcement(share_path: &std::path::Path, token: &MountToken) {
    let readonly_root = SharedRoot::open(share_path, true).unwrap();
    let ro_handle = SmbServer::start(SmbServerConfig::new(
        readonly_root,
        "KonnextShare",
        "konnext",
        token.clone(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .unwrap();
    let (mut ro_sock, session_id, tree_id) = smb2_connect_tree(ro_handle.local_addr(), token).await;

    let ro_write_deny = smb2_roundtrip(
        &mut ro_sock,
        SMB2_CMD_CREATE,
        4,
        session_id,
        tree_id,
        &build_smb2_create_body(
            0x4000_0000,
            CreateDisposition::Create as u32,
            0,
            "blocked.txt",
        ),
    )
    .await;
    assert_eq!(smb2_resp_status(&ro_write_deny), STATUS_ACCESS_DENIED);
    assert!(!share_path.join("blocked.txt").exists());

    let ro_del_deny = smb2_roundtrip(
        &mut ro_sock,
        SMB2_CMD_CREATE,
        5,
        session_id,
        tree_id,
        &build_smb2_create_body(
            0x0001_0000,
            CreateDisposition::Open as u32,
            CreateOptions::DELETE_ON_CLOSE,
            "readme.txt",
        ),
    )
    .await;
    assert_eq!(smb2_resp_status(&ro_del_deny), STATUS_ACCESS_DENIED);
    assert!(share_path.join("readme.txt").exists());

    drop(ro_sock);
    ro_handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn smb2_server_auth_ntlmssp_crud_readonly_traversal_and_move_to_trash_e2e() {
    let outside_dir = TempDir::new().unwrap();
    let outside_secret = outside_dir.path().join("outside.txt");
    std::fs::write(&outside_secret, b"must-not-escape").unwrap();

    let share_dir = TempDir::new().unwrap();
    let trash_target_1 = format!("smb-del-doc-{}.txt", Uuid::new_v4());
    let trash_target_2 = format!("smb-del-setinfo-{}.txt", Uuid::new_v4());
    std::fs::write(share_dir.path().join("readme.txt"), b"konnext-smb-seed").unwrap();
    std::fs::write(
        share_dir.path().join(&trash_target_1),
        b"delete-on-close-bytes",
    )
    .unwrap();
    std::fs::write(
        share_dir.path().join(&trash_target_2),
        b"set-info-trash-bytes",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_secret, share_dir.path().join("sym_escape")).unwrap();

    let public_ip = IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8));
    let shared_root = SharedRoot::open(share_dir.path(), false).unwrap();
    let token = MountToken::generate();
    assert!(matches!(
        SmbServer::start(SmbServerConfig::new(
            shared_root.clone(),
            "KonnextShare",
            "konnext",
            token.clone(),
            public_ip,
        ))
        .await,
        Err(NetError::AddressBlocked(ip)) if ip == public_ip
    ));

    let handle = SmbServer::start(SmbServerConfig::new(
        shared_root,
        "KonnextShare",
        "konnext",
        token.clone(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .expect("start smb server");

    let offer = handle.offer();
    offer.validate().expect("valid SmbShareOffer");
    assert_eq!(offer.auth_token_hash, token.hash());

    smb2_verify_auth_and_ntlmssp(handle.local_addr(), &token).await;
    let (mut sock, session_id, tree_id) = smb2_connect_tree(handle.local_addr(), &token).await;
    smb2_verify_dir_and_escapes(&mut sock, session_id, tree_id).await;
    smb2_verify_file_write_read(&mut sock, session_id, tree_id, share_dir.path()).await;
    smb2_verify_trash_deletes(
        &mut sock,
        session_id,
        tree_id,
        share_dir.path(),
        &trash_target_1,
        &trash_target_2,
    )
    .await;
    drop(sock);
    handle.shutdown().await.unwrap();

    smb2_verify_readonly_enforcement(share_dir.path(), &token).await;
    assert_eq!(std::fs::read(&outside_secret).unwrap(), b"must-not-escape");
}

fn spawn_test_usbmux_server(
    listener: TcpListener,
    raw_udid: &'static str,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Connection 1: ListDevices
        let (mut s1, _) = listener.accept().await.unwrap();
        let (ver, msg, tag, plist) = read_usbmux_packet(&mut s1).await.unwrap();
        assert_eq!(ver, USBMUX_PROTOCOL_VERSION);
        assert_eq!(msg, USBMUX_MESSAGE_PLIST);
        assert_eq!(plist.get_str("MessageType"), Some("ListDevices"));

        let dev_props = PlistValue::Dict(vec![
            ("DeviceID".into(), PlistValue::Integer(42)),
            ("SerialNumber".into(), PlistValue::String(raw_udid.into())),
            ("ConnectionType".into(), PlistValue::String("USB".into())),
            ("ProductID".into(), PlistValue::Integer(0x12A8)),
            ("LocationID".into(), PlistValue::Integer(0x1420_0000)),
            (
                "DeviceName".into(),
                PlistValue::String("Syfer iPhone 16".into()),
            ),
            ("iOSVersion".into(), PlistValue::String("18.2".into())),
        ]);
        let list_reply = PlistValue::Dict(vec![(
            "DeviceList".into(),
            PlistValue::Array(vec![PlistValue::Dict(vec![
                ("DeviceID".into(), PlistValue::Integer(42)),
                ("MessageType".into(), PlistValue::String("Attached".into())),
                ("Properties".into(), dev_props.clone()),
            ])]),
        )]);
        write_usbmux_packet(&mut s1, tag, &list_reply)
            .await
            .unwrap();

        // Connection 2: Listen
        let (mut s2, _) = listener.accept().await.unwrap();
        let (_, _, tag2, plist2) = read_usbmux_packet(&mut s2).await.unwrap();
        assert_eq!(plist2.get_str("MessageType"), Some("Listen"));
        let ok_res = PlistValue::Dict(vec![
            ("MessageType".into(), PlistValue::String("Result".into())),
            ("Number".into(), PlistValue::Integer(0)),
        ]);
        write_usbmux_packet(&mut s2, tag2, &ok_res).await.unwrap();
        let attached_evt = PlistValue::Dict(vec![
            ("MessageType".into(), PlistValue::String("Attached".into())),
            ("DeviceID".into(), PlistValue::Integer(42)),
            ("Properties".into(), dev_props),
        ]);
        write_usbmux_packet(&mut s2, 0, &attached_evt)
            .await
            .unwrap();
        let detached_evt = PlistValue::Dict(vec![
            ("MessageType".into(), PlistValue::String("Detached".into())),
            ("DeviceID".into(), PlistValue::Integer(42)),
        ]);
        write_usbmux_packet(&mut s2, 0, &detached_evt)
            .await
            .unwrap();

        // Connection 3: Connect + bidirectional screen/touch relay stream
        let (mut s3, _) = listener.accept().await.unwrap();
        let (_, _, tag3, plist3) = read_usbmux_packet(&mut s3).await.unwrap();
        assert_eq!(plist3.get_str("MessageType"), Some("Connect"));
        assert_eq!(plist3.get_int("DeviceID"), Some(42));
        assert_eq!(
            plist3.get_int("PortNumber"),
            Some(i64::from(port_to_usbmux_be(47960)))
        );
        write_usbmux_packet(&mut s3, tag3, &ok_res).await.unwrap();

        let frame_bytes = vec![0xAAu8, 0xBB, 0xCC, 0xDD];
        let screen_msg = UsbRelayMessage::ScreenFrame {
            meta: ScreenFrameMeta {
                stream_id: Uuid::new_v4(),
                seq: 1,
                source: ScreenSource::Monitor { monitor_id: 0 },
                format: FrameFormat::Jpeg,
                width: 1179,
                height: 2556,
                payload_len: u32::try_from(frame_bytes.len()).unwrap(),
                blake3_hash: *blake3::hash(&frame_bytes).as_bytes(),
            },
            payload: frame_bytes,
        };
        let encoded_frame = screen_msg.encode_framed().unwrap();
        s3.write_all(&encoded_frame).await.unwrap();

        let touch_back = UsbRelayMessage::read_framed(&mut s3).await.unwrap();
        assert_eq!(
            touch_back,
            UsbRelayMessage::TouchEvent(PhoneTouchEvent::Tap {
                x_norm: 0.5,
                y_norm: 0.75,
            })
        );
    })
}

#[tokio::test]
async fn usbmuxd_list_devices_connect_port_listen_udid_hash_and_mesh_relay_e2e() {
    let raw_udid = "00008130-001C25882E00001E";
    let expected_hash = hash_udid(raw_udid);

    // Non-loopback TCP endpoint must be rejected
    assert!(matches!(
        UsbmuxClient::new(UsbmuxEndpoint::Tcp("192.168.1.25:27015".parse().unwrap())),
        Err(NetError::AddressBlocked(_))
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mux_addr: SocketAddr = listener.local_addr().unwrap();
    let server_task = spawn_test_usbmux_server(listener, raw_udid);

    let client = UsbmuxClient::new(UsbmuxEndpoint::Tcp(mux_addr)).unwrap();
    let devices = client.list_devices().await.unwrap();
    assert_eq!(devices.len(), 1);
    let dev = &devices[0];
    assert_eq!(dev.device_id, 42);
    assert_eq!(dev.udid_hash, expected_hash);
    assert_eq!(dev.connection_type, UsbmuxConnectionType::Usb);
    assert_eq!(dev.product_id, Some(0x12A8));
    assert_eq!(dev.device_name.as_deref(), Some("Syfer iPhone 16"));
    let dev_dbg = format!("{dev:?}");
    assert!(
        !dev_dbg.contains(raw_udid),
        "raw UDID must NEVER appear in Debug output: {dev_dbg}"
    );

    let offer = device_to_session_offer(dev, 47960, true).unwrap();
    offer.validate().unwrap();
    assert_eq!(offer.udid_hash, expected_hash);

    let mut events = client.usbmux_listen().await.unwrap();
    let first_event = events.next_event().await.unwrap().unwrap();
    let UsbmuxEvent::Attached(info) = first_event else {
        panic!("expected Attached event, got {first_event:?}");
    };
    assert_eq!(info.udid_hash, expected_hash);
    assert_eq!(
        events.next_event().await.unwrap(),
        Some(UsbmuxEvent::Detached { device_id: 42 })
    );

    let stream = client.connect_port(42, 47960).await.unwrap();
    let (touch_tx, touch_rx) = mpsc::channel::<PhoneTouchEvent>(8);
    let (frame_tx, mut frame_rx) = mpsc::channel::<(ScreenFrameMeta, Vec<u8>)>(8);
    let relay = spawn_usb_mesh_relay(stream, touch_rx, frame_tx);

    let (meta, payload) = tokio::time::timeout(Duration::from_secs(3), frame_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(meta.seq, 1);
    assert_eq!(payload, vec![0xAA, 0xBB, 0xCC, 0xDD]);

    touch_tx
        .send(PhoneTouchEvent::Tap {
            x_norm: 0.5,
            y_norm: 0.75,
        })
        .await
        .unwrap();
    relay.shutdown().await.unwrap();
    server_task.await.unwrap();
}

#[tokio::test]
async fn airplay_pin_rate_limit_persists_across_reconnects_and_teardown_requires_auth() {
    let cfg = AirPlayReceiverConfig::new("Konnext PIN Guard", IpAddr::V4(Ipv4Addr::LOCALHOST))
        .with_pin("7319");
    let (handle, _frames_rx) = AirPlayReceiver::start(cfg).await.expect("start airplay");

    let mut authed = TcpStream::connect(handle.airplay_addr()).await.unwrap();
    assert_eq!(
        send_http_or_rtsp(
            &mut authed,
            "POST /pair-pin-verify HTTP/1.1\r\nHost: localhost\r\nCSeq: 1\r\nContent-Length: 14\r\n\r\n{\"pin\":\"7319\"}",
        )
        .await
        .0,
        200
    );
    let (_, setup_head, _) = send_http_or_rtsp(
        &mut authed,
        "SETUP rtsp://127.0.0.1/stream/video RTSP/1.0\r\nCSeq: 2\r\nX-Apple-Device-Name: Legit\r\nTransport: RTP/AVP/UDP;unicast;mode=screen\r\n\r\n",
    )
    .await;
    let session = header_value(&setup_head, "Session").unwrap().to_string();
    assert_eq!(
        send_http_or_rtsp(
            &mut authed,
            &format!(
                "RECORD rtsp://127.0.0.1/stream RTSP/1.0\r\nCSeq: 3\r\nSession: {session}\r\n\r\n"
            ),
        )
        .await
        .0,
        200
    );
    assert!(handle.status().mirroring_active);

    // Unverified connection attempting TEARDOWN must fail with 401 and leave active stream intact
    let mut attacker = TcpStream::connect(handle.airplay_addr()).await.unwrap();
    let (td_code, _, _) = send_http_or_rtsp(
        &mut attacker,
        &format!(
            "TEARDOWN rtsp://127.0.0.1/stream RTSP/1.0\r\nCSeq: 1\r\nSession: {session}\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(td_code, 401);
    assert!(handle.status().mirroring_active);

    // Cross-connection brute-force: 5 bad PIN guesses across fresh TCP sockets trigger 429
    for attempt in 0..5 {
        let mut c = TcpStream::connect(handle.airplay_addr()).await.unwrap();
        let body = br#"{"pin":"0000"}"#;
        let req = format!(
            "POST /pair-pin-verify HTTP/1.1\r\nHost: localhost\r\nCSeq: {}\r\nContent-Length: {}\r\n\r\n{}",
            attempt + 1,
            body.len(),
            std::str::from_utf8(body).unwrap()
        );
        let (code, _, _) = send_http_or_rtsp(&mut c, &req).await;
        assert_eq!(code, 401);
    }

    let mut locked = TcpStream::connect(handle.airplay_addr()).await.unwrap();
    let (start_code, _, _) = send_http_or_rtsp(
        &mut locked,
        "POST /pair-pin-start HTTP/1.1\r\nHost: localhost\r\nCSeq: 1\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert_eq!(start_code, 429);

    let mut locked_verify = TcpStream::connect(handle.airplay_addr()).await.unwrap();
    let (verify_code, _, _) = send_http_or_rtsp(
        &mut locked_verify,
        "POST /pair-pin-verify HTTP/1.1\r\nHost: localhost\r\nCSeq: 2\r\nContent-Length: 14\r\n\r\n{\"pin\":\"7319\"}",
    )
    .await;
    assert_eq!(verify_code, 429);

    drop(authed);
    handle.shutdown().await.unwrap();
}

fn collect_dir_page_names(resp: &[u8]) -> Vec<String> {
    let buf_len = usize::try_from(u32::from_le_bytes(resp[68..72].try_into().unwrap())).unwrap();
    assert_ne!(buf_len, 0);
    let slice = &resp[72..72 + buf_len];
    let mut names = Vec::new();
    let mut off = 0usize;
    loop {
        let next = u32::from_le_bytes(slice[off..off + 4].try_into().unwrap()) as usize;
        let name_len = u32::from_le_bytes(slice[off + 60..off + 64].try_into().unwrap()) as usize;
        let utf16: Vec<u16> = slice[off + 94..off + 94 + name_len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        names.push(String::from_utf16(&utf16).unwrap());
        if next == 0 {
            break;
        }
        assert!(
            off + next < slice.len(),
            "NextEntryOffset {next} exceeds returned OutputBufferLength {}",
            slice.len()
        );
        off += next;
    }
    names
}

#[tokio::test]
async fn smb2_query_directory_truncation_zeroes_trailing_next_offset_and_paginates() {
    let dir = TempDir::new().unwrap();
    for name in ["alpha.txt", "beta.txt", "gamma.txt"] {
        std::fs::write(dir.path().join(name), name.as_bytes()).unwrap();
    }
    let root = SharedRoot::open(dir.path(), false).unwrap();
    let token = MountToken::generate();
    let handle = SmbServer::start(SmbServerConfig::new(
        root,
        "KonnextShare",
        "konnext",
        token.clone(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .unwrap();

    let (mut sock, session_id, tree_id) = smb2_connect_tree(handle.local_addr(), &token).await;
    let create_dir = smb2_roundtrip(
        &mut sock,
        SMB2_CMD_CREATE,
        5,
        session_id,
        tree_id,
        &build_smb2_create_body(
            0x0012_0089,
            CreateDisposition::Open as u32,
            CreateOptions::DIRECTORY_FILE,
            "",
        ),
    )
    .await;
    assert_eq!(smb2_resp_status(&create_dir), STATUS_SUCCESS);
    let dir_fid = parse_create_file_id(&create_dir);

    let mut seen = Vec::new();
    let mut msg_id = 6u64;
    let mut flags = 1u8; // first request uses SMB2_RESTART_SCANS
    loop {
        let q = smb2_roundtrip(
            &mut sock,
            SMB2_CMD_QUERY_DIRECTORY,
            msg_id,
            session_id,
            tree_id,
            &build_smb2_query_dir_body_with_opts(dir_fid, flags, "*", 128),
        )
        .await;
        msg_id += 1;
        flags = 0;
        let st = smb2_resp_status(&q);
        if st == STATUS_NO_MORE_FILES {
            break;
        }
        assert_eq!(st, STATUS_SUCCESS);
        seen.extend(collect_dir_page_names(&q));
    }
    seen.sort();
    assert_eq!(seen, vec!["alpha.txt", "beta.txt", "gamma.txt"]);

    drop(sock);
    handle.shutdown().await.unwrap();
}

#[test]
fn usbmux_plist_rejects_excessive_nesting_depth() {
    let mut xml = String::from("<plist version=\"1.0\">");
    for _ in 0..80 {
        xml.push_str("<dict><key>n</key>");
    }
    xml.push_str("<string>leaf</string>");
    for _ in 0..80 {
        xml.push_str("</dict>");
    }
    xml.push_str("</plist>");
    assert!(
        PlistValue::from_xml_bytes(xml.as_bytes()).is_err(),
        "deeply nested usbmux plist must be rejected before overflowing the stack"
    );
}
