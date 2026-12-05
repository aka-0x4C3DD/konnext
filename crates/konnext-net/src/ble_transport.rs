use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use btleplug::api::{
    Central, CentralState, CharPropFlags, Characteristic, Manager as _, Peripheral as _,
    ScanFilter, WriteType,
};
use btleplug::platform::{Adapter, Manager, Peripheral};
use bytes::Bytes;
use futures_util::StreamExt;
use konnext_proto::error::ProtoError;
use konnext_proto::message::{Envelope, KvmDatagram};
use konnext_proto::offnet::TransportKind;
use konnext_proto::transport::{PeerSessionInfo, PeerTransport};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{Mutex, mpsc};
use tokio::task::AbortHandle;
use uuid::Uuid;

use crate::error::NetError;
use crate::offnet_session::{
    MAX_OFFNET_WIRE_FRAME_BYTES, OffNetDatagramBridge, OffNetLane, OffNetPacketLink, OffNetSession,
    OffNetSessionConfig, perform_offnet_handshake,
};

/// Konnext `blepipe` GATT Service UUID (`4b4e5854-0001-4000-8000-6b6f6e6e6578`).
pub const KONNEXT_BLE_SERVICE_UUID: Uuid =
    Uuid::from_u128(0x4b4e_5854_0001_4000_8000_6b6f_6e6e_6578);
/// GATT Characteristic for SPAKE2 handshake + Control `Envelope` frames (`Write` + `Notify`).
pub const KONNEXT_BLE_CONTROL_CHAR_UUID: Uuid =
    Uuid::from_u128(0x4b4e_5854_0002_4000_8000_6b6f_6e6e_6578);
/// GATT Characteristic for low-jitter `KvmDatagram` frames (`WriteWithoutResponse` + `Notify`).
pub const KONNEXT_BLE_DATAGRAM_CHAR_UUID: Uuid =
    Uuid::from_u128(0x4b4e_5854_0003_4000_8000_6b6f_6e6e_6578);
/// GATT Characteristic for bulk `Bytes` payload frames (`Write` + `Notify`).
pub const KONNEXT_BLE_BULK_CHAR_UUID: Uuid =
    Uuid::from_u128(0x4b4e_5854_0004_4000_8000_6b6f_6e6e_6578);

pub const MIN_ATT_MTU: u16 = 23;
pub const MAX_ATT_MTU: u16 = 515;
pub const DEFAULT_BLE_ATT_MTU: u16 = 185;
pub const MIN_ATT_CHUNK_BYTES: usize = 20;
pub const MAX_ATT_CHUNK_BYTES: usize = 512;

const ATT_OPCODE_OVERHEAD_BYTES: usize = 3;
const ATT_FLAG_START: u8 = 0x01;
const ATT_FLAG_END: u8 = 0x02;
const ATT_FLAG_MASK: u8 = ATT_FLAG_START | ATT_FLAG_END;
const ATT_CONT_HEADER_BYTES: usize = 5;
const ATT_START_HEADER_BYTES: usize = 9;
const MAX_INFLIGHT_ATT_ASSEMBLIES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttMtu(u16);

impl AttMtu {
    pub fn from_att_mtu(att_mtu: u16) -> Result<Self, NetError> {
        if att_mtu < MIN_ATT_MTU {
            return Err(NetError::Bluetooth(format!(
                "ATT MTU {att_mtu} below minimum {MIN_ATT_MTU}"
            )));
        }
        Ok(Self(att_mtu.min(MAX_ATT_MTU)))
    }

    pub fn from_payload_bytes(chunk_bytes: usize) -> Result<Self, NetError> {
        if !(MIN_ATT_CHUNK_BYTES..=MAX_ATT_CHUNK_BYTES).contains(&chunk_bytes) {
            return Err(NetError::Bluetooth(format!(
                "ATT payload size {chunk_bytes} out of bounds ({MIN_ATT_CHUNK_BYTES}..={MAX_ATT_CHUNK_BYTES})"
            )));
        }
        let mtu = u16::try_from(chunk_bytes + ATT_OPCODE_OVERHEAD_BYTES)
            .map_err(|_| NetError::Bluetooth("ATT MTU overflow".into()))?;
        Ok(Self(mtu))
    }

    #[must_use]
    pub const fn att_mtu(self) -> u16 {
        self.0
    }

    #[must_use]
    pub const fn max_chunk_bytes(self) -> usize {
        let payload = (self.0 as usize).saturating_sub(ATT_OPCODE_OVERHEAD_BYTES);
        if payload < MIN_ATT_CHUNK_BYTES {
            MIN_ATT_CHUNK_BYTES
        } else if payload > MAX_ATT_CHUNK_BYTES {
            MAX_ATT_CHUNK_BYTES
        } else {
            payload
        }
    }
}

impl Default for AttMtu {
    fn default() -> Self {
        Self(DEFAULT_BLE_ATT_MTU)
    }
}

pub fn segment_att_pdu(
    msg_id: u16,
    max_chunk_bytes: usize,
    pdu: &[u8],
) -> Result<Vec<Vec<u8>>, NetError> {
    if !(MIN_ATT_CHUNK_BYTES..=MAX_ATT_CHUNK_BYTES).contains(&max_chunk_bytes) {
        return Err(NetError::Bluetooth(format!(
            "ATT chunk limit {max_chunk_bytes} out of bounds ({MIN_ATT_CHUNK_BYTES}..={MAX_ATT_CHUNK_BYTES})"
        )));
    }
    if pdu.is_empty() || pdu.len() > MAX_OFFNET_WIRE_FRAME_BYTES {
        return Err(NetError::Bluetooth(format!(
            "ATT PDU length {} invalid or exceeds {MAX_OFFNET_WIRE_FRAME_BYTES}",
            pdu.len()
        )));
    }

    let first_cap = max_chunk_bytes - ATT_START_HEADER_BYTES;
    let cont_cap = max_chunk_bytes - ATT_CONT_HEADER_BYTES;
    let total_len = u32::try_from(pdu.len())
        .map_err(|_| NetError::Bluetooth("ATT PDU length overflow".into()))?;

    let mut segments = Vec::new();
    let first_take = pdu.len().min(first_cap);
    let single = first_take == pdu.len();
    let first_flags = ATT_FLAG_START | if single { ATT_FLAG_END } else { 0 };

    let mut first = Vec::with_capacity(ATT_START_HEADER_BYTES + first_take);
    first.push(first_flags);
    first.extend_from_slice(&msg_id.to_be_bytes());
    first.extend_from_slice(&0u16.to_be_bytes());
    first.extend_from_slice(&total_len.to_be_bytes());
    first.extend_from_slice(&pdu[..first_take]);
    segments.push(first);

    if !single {
        let rest = &pdu[first_take..];
        let total_cont = rest.len().div_ceil(cont_cap);
        for (idx, slice) in rest.chunks(cont_cap).enumerate() {
            let seg_index = u16::try_from(idx + 1)
                .map_err(|_| NetError::Bluetooth("ATT segment count exceeds u16".into()))?;
            let is_last = idx + 1 == total_cont;
            let flags = if is_last { ATT_FLAG_END } else { 0 };

            let mut seg = Vec::with_capacity(ATT_CONT_HEADER_BYTES + slice.len());
            seg.push(flags);
            seg.extend_from_slice(&msg_id.to_be_bytes());
            seg.extend_from_slice(&seg_index.to_be_bytes());
            seg.extend_from_slice(slice);
            segments.push(seg);
        }
    }

    Ok(segments)
}

#[derive(Debug)]
struct AttAssembly {
    total_len: usize,
    next_seg_index: u16,
    buf: Vec<u8>,
}

#[derive(Debug)]
pub struct AttReassembler {
    max_pdu_bytes: usize,
    max_chunk_bytes: usize,
    order: VecDeque<u16>,
    inflight: HashMap<u16, AttAssembly>,
}

impl Default for AttReassembler {
    fn default() -> Self {
        Self::new(MAX_OFFNET_WIRE_FRAME_BYTES, MAX_ATT_CHUNK_BYTES)
    }
}

impl AttReassembler {
    #[must_use]
    pub fn new(max_pdu_bytes: usize, max_chunk_bytes: usize) -> Self {
        Self {
            max_pdu_bytes,
            max_chunk_bytes: max_chunk_bytes.clamp(MIN_ATT_CHUNK_BYTES, MAX_ATT_CHUNK_BYTES),
            order: VecDeque::new(),
            inflight: HashMap::new(),
        }
    }

    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<Option<Vec<u8>>, NetError> {
        if chunk.len() < ATT_CONT_HEADER_BYTES || chunk.len() > self.max_chunk_bytes {
            return Err(NetError::Bluetooth(format!(
                "ATT chunk length {} out of bounds",
                chunk.len()
            )));
        }
        let flags = chunk[0];
        if (flags & !ATT_FLAG_MASK) != 0 {
            return Err(NetError::Bluetooth("unknown ATT segment flags".into()));
        }
        let msg_id = u16::from_be_bytes([chunk[1], chunk[2]]);
        let seg_index = u16::from_be_bytes([chunk[3], chunk[4]]);
        let is_start = (flags & ATT_FLAG_START) != 0;
        let is_end = (flags & ATT_FLAG_END) != 0;

        if is_start {
            self.push_start_chunk(msg_id, seg_index, is_end, chunk)
        } else {
            self.push_cont_chunk(msg_id, seg_index, is_end, chunk)
        }
    }

    fn push_start_chunk(
        &mut self,
        msg_id: u16,
        seg_index: u16,
        is_end: bool,
        chunk: &[u8],
    ) -> Result<Option<Vec<u8>>, NetError> {
        if seg_index != 0 || chunk.len() < ATT_START_HEADER_BYTES {
            return Err(NetError::Bluetooth(
                "malformed ATT START segment header".into(),
            ));
        }
        let total_len = u32::from_be_bytes([chunk[5], chunk[6], chunk[7], chunk[8]]) as usize;
        if total_len == 0 || total_len > self.max_pdu_bytes {
            return Err(NetError::Bluetooth(format!(
                "ATT PDU total_len {total_len} out of bounds"
            )));
        }
        let data = &chunk[ATT_START_HEADER_BYTES..];
        if data.len() > total_len {
            return Err(NetError::Bluetooth(
                "ATT START segment exceeds declared total_len".into(),
            ));
        }
        if is_end {
            if data.len() != total_len {
                return Err(NetError::Bluetooth(
                    "single ATT segment length mismatches total_len".into(),
                ));
            }
            self.inflight.remove(&msg_id);
            self.order.retain(|&id| id != msg_id);
            return Ok(Some(data.to_vec()));
        }
        if data.is_empty() {
            return Err(NetError::Bluetooth("empty ATT START payload".into()));
        }

        if !self.inflight.contains_key(&msg_id) {
            if self.inflight.len() >= MAX_INFLIGHT_ATT_ASSEMBLIES
                && let Some(oldest) = self.order.pop_front()
            {
                self.inflight.remove(&oldest);
            }
            self.order.push_back(msg_id);
        }
        let mut buf = Vec::with_capacity(total_len.min(4096));
        buf.extend_from_slice(data);
        self.inflight.insert(
            msg_id,
            AttAssembly {
                total_len,
                next_seg_index: 1,
                buf,
            },
        );
        Ok(None)
    }

    fn push_cont_chunk(
        &mut self,
        msg_id: u16,
        seg_index: u16,
        is_end: bool,
        chunk: &[u8],
    ) -> Result<Option<Vec<u8>>, NetError> {
        let Some(mut assembly) = self.inflight.remove(&msg_id) else {
            return Err(NetError::Bluetooth(format!(
                "ATT continuation segment for unknown msg_id {msg_id}"
            )));
        };
        if seg_index != assembly.next_seg_index {
            self.order.retain(|&id| id != msg_id);
            return Err(NetError::Bluetooth(format!(
                "out-of-order ATT segment: expected {}, got {seg_index}",
                assembly.next_seg_index
            )));
        }

        let data = &chunk[ATT_CONT_HEADER_BYTES..];
        if data.is_empty() || assembly.buf.len() + data.len() > assembly.total_len {
            self.order.retain(|&id| id != msg_id);
            return Err(NetError::Bluetooth(
                "ATT continuation segment empty or overflows total_len".into(),
            ));
        }

        assembly.buf.extend_from_slice(data);
        assembly.next_seg_index = assembly
            .next_seg_index
            .checked_add(1)
            .ok_or_else(|| NetError::Bluetooth("ATT segment index overflow".into()))?;

        if is_end {
            self.order.retain(|&id| id != msg_id);
            if assembly.buf.len() != assembly.total_len {
                return Err(NetError::Bluetooth(
                    "ATT END segment arrived before declared total_len".into(),
                ));
            }
            return Ok(Some(assembly.buf));
        }

        if assembly.buf.len() == assembly.total_len {
            self.order.retain(|&id| id != msg_id);
            return Err(NetError::Bluetooth(
                "ATT transfer reached total_len without END flag".into(),
            ));
        }

        self.inflight.insert(msg_id, assembly);
        Ok(None)
    }
}

pub struct AttChunkedStreamLink<S> {
    mtu: AttMtu,
    reader: Mutex<(ReadHalf<S>, AttReassembler)>,
    writer: Mutex<(WriteHalf<S>, u16)>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> AttChunkedStreamLink<S> {
    #[must_use]
    pub fn new(stream: S, mtu: AttMtu) -> Self {
        let (read_half, write_half) = tokio::io::split(stream);
        let reassembler = AttReassembler::new(MAX_OFFNET_WIRE_FRAME_BYTES, mtu.max_chunk_bytes());
        Self {
            mtu,
            reader: Mutex::new((read_half, reassembler)),
            writer: Mutex::new((write_half, 0)),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> OffNetPacketLink
    for AttChunkedStreamLink<S>
{
    async fn send_packet(&self, packet: Vec<u8>) -> Result<(), NetError> {
        let mut guard = self.writer.lock().await;
        let (ref mut write_half, ref mut next_msg_id) = *guard;
        let msg_id = *next_msg_id;
        *next_msg_id = next_msg_id.wrapping_add(1);

        let chunks = segment_att_pdu(msg_id, self.mtu.max_chunk_bytes(), &packet)?;
        for chunk in chunks {
            let chunk_len = u16::try_from(chunk.len())
                .map_err(|_| NetError::Bluetooth("ATT chunk length overflow".into()))?;
            write_half.write_all(&chunk_len.to_be_bytes()).await?;
            write_half.write_all(&chunk).await?;
        }
        write_half.flush().await?;
        Ok(())
    }

    async fn recv_packet(&self) -> Result<Vec<u8>, NetError> {
        let mut guard = self.reader.lock().await;
        let (ref mut read_half, ref mut reassembler) = *guard;
        let max_chunk = self.mtu.max_chunk_bytes();
        loop {
            let mut len_buf = [0u8; 2];
            read_half.read_exact(&mut len_buf).await?;
            let len = u16::from_be_bytes(len_buf) as usize;
            if len < ATT_CONT_HEADER_BYTES || len > max_chunk {
                return Err(NetError::Bluetooth(format!(
                    "ATT wire chunk length {len} outside 5..={max_chunk}"
                )));
            }
            let mut chunk = vec![0u8; len];
            read_half.read_exact(&mut chunk).await?;
            if let Some(pdu) = reassembler.push_chunk(&chunk)? {
                return Ok(pdu);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BleAdapterInfo {
    pub info: String,
    /// Informational hardware MAC address only — NEVER grants trust or capabilities.
    pub address: Option<String>,
    pub powered: bool,
    pub backend: &'static str,
}

#[derive(Debug, Clone)]
pub struct BleDiscoveredPeer {
    pub local_name: Option<String>,
    /// Informational Bluetooth address only — NEVER grants trust or capabilities.
    pub address: String,
    pub rssi: Option<i16>,
    pub service_data: HashMap<Uuid, Vec<u8>>,
    pub peripheral: Peripheral,
}

#[must_use]
const fn active_ble_backend_name() -> &'static str {
    if cfg!(target_os = "linux") {
        "bluez"
    } else if cfg!(target_os = "windows") {
        "winrt"
    } else if cfg!(target_vendor = "apple") {
        "corebluetooth"
    } else if cfg!(target_os = "android") {
        "android-ble"
    } else {
        "btleplug"
    }
}

pub async fn probe_ble_adapters() -> Result<Vec<BleAdapterInfo>, NetError> {
    let manager = Manager::new()
        .await
        .map_err(|e| NetError::Bluetooth(format!("BLE manager unavailable: {e}")))?;
    let adapters = manager
        .adapters()
        .await
        .map_err(|e| NetError::Bluetooth(format!("failed to list BLE adapters: {e}")))?;

    let mut out = Vec::with_capacity(adapters.len());
    for adapter in adapters {
        out.push(inspect_ble_adapter(&adapter).await?);
    }
    Ok(out)
}

async fn inspect_ble_adapter(adapter: &Adapter) -> Result<BleAdapterInfo, NetError> {
    let info = adapter
        .adapter_info()
        .await
        .map_err(|e| NetError::Bluetooth(e.to_string()))?;
    let state = adapter
        .adapter_state()
        .await
        .map_err(|e| NetError::Bluetooth(e.to_string()))?;
    let address = adapter
        .adapter_address()
        .await
        .ok()
        .flatten()
        .map(|addr| addr.to_string());
    Ok(BleAdapterInfo {
        info,
        address,
        powered: state == CentralState::PoweredOn,
        backend: active_ble_backend_name(),
    })
}

pub async fn scan_konnext_ble_peers(
    adapter: &Adapter,
    scan_duration: Duration,
) -> Result<Vec<BleDiscoveredPeer>, NetError> {
    let filter = ScanFilter {
        services: vec![KONNEXT_BLE_SERVICE_UUID],
    };
    adapter
        .start_scan(filter)
        .await
        .map_err(|e| NetError::Bluetooth(format!("BLE scan start failed: {e}")))?;
    tokio::time::sleep(scan_duration).await;
    let _ = adapter.stop_scan().await;

    let peripherals = adapter
        .peripherals()
        .await
        .map_err(|e| NetError::Bluetooth(format!("BLE peripherals query failed: {e}")))?;
    let mut found = Vec::new();
    for peripheral in peripherals {
        let Ok(Some(props)) = peripheral.properties().await else {
            continue;
        };
        if !props.services.contains(&KONNEXT_BLE_SERVICE_UUID) {
            continue;
        }
        found.push(BleDiscoveredPeer {
            local_name: props.local_name.or(props.advertisement_name),
            address: props.address.to_string(),
            rssi: props.rssi,
            service_data: props.service_data,
            peripheral,
        });
    }
    Ok(found)
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BluezDiscoveryState {
    Idle,
    Discovering,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluezAdapterStatus {
    pub object_path: String,
    /// Informational hardware MAC address only — NEVER grants trust or capabilities.
    pub address: String,
    pub alias: String,
    pub powered: bool,
    pub discoverable: bool,
    pub pairable: bool,
    pub discovery: BluezDiscoveryState,
}

#[cfg(target_os = "linux")]
pub async fn probe_bluez_dbus_adapters() -> Result<Vec<BluezAdapterStatus>, NetError> {
    let conn = zbus::Connection::system()
        .await
        .map_err(|e| NetError::Bluetooth(format!("system D-Bus unavailable for BlueZ: {e}")))?;
    probe_bluez_dbus_on_connection(&conn).await
}

#[cfg(target_os = "linux")]
pub async fn probe_bluez_dbus_on_connection(
    conn: &zbus::Connection,
) -> Result<Vec<BluezAdapterStatus>, NetError> {
    use zbus::Variant;

    let proxy = zbus::fdo::ObjectManagerProxy::builder(conn)
        .destination("org.bluez")
        .path("/")
        .build()
        .await
        .map_err(|e| NetError::Bluetooth(format!("BlueZ ObjectManager proxy error: {e}")))?;

    let objects = proxy
        .get_managed_objects()
        .await
        .map_err(|e| NetError::Bluetooth(format!("org.bluez unavailable on D-Bus: {e}")))?;

    let mut adapters = Vec::new();
    for (path, interfaces) in objects {
        let Some(props) = interfaces.get("org.bluez.Adapter1") else {
            continue;
        };
        let get_str = |key: &str| -> String {
            props
                .get(key)
                .and_then(|v| match **v {
                    Variant::Str(ref s) => Some(s.to_string()),
                    _ => None,
                })
                .unwrap_or_default()
        };
        let get_bool = |key: &str| -> bool {
            props
                .get(key)
                .is_some_and(|v| matches!(**v, Variant::Bool(true)))
        };
        adapters.push(BluezAdapterStatus {
            object_path: path.to_string(),
            address: get_str("Address"),
            alias: get_str("Alias"),
            powered: get_bool("Powered"),
            discoverable: get_bool("Discoverable"),
            pairable: get_bool("Pairable"),
            discovery: if get_bool("Discovering") {
                BluezDiscoveryState::Discovering
            } else {
                BluezDiscoveryState::Idle
            },
        });
    }
    adapters.sort_by(|a, b| a.object_path.cmp(&b.object_path));
    Ok(adapters)
}

pub struct BtleplugGattLink {
    peripheral: Peripheral,
    mtu: AttMtu,
    control_char: Characteristic,
    datagram_char: Option<Characteristic>,
    bulk_char: Option<Characteristic>,
    next_msg_id: AtomicU16,
    write_lock: Mutex<()>,
    stream_rx: Mutex<mpsc::Receiver<Vec<u8>>>,
    dgram_rx: StdMutexOption<mpsc::Receiver<Vec<u8>>>,
    demux_abort: AbortHandle,
}

type StdMutexOption<T> = std::sync::Mutex<Option<T>>;

impl Drop for BtleplugGattLink {
    fn drop(&mut self) {
        self.demux_abort.abort();
    }
}

impl BtleplugGattLink {
    pub async fn connect(peripheral: Peripheral) -> Result<Self, NetError> {
        if !peripheral
            .is_connected()
            .await
            .map_err(|e| NetError::Bluetooth(e.to_string()))?
        {
            peripheral
                .connect()
                .await
                .map_err(|e| NetError::Bluetooth(format!("BLE connect failed: {e}")))?;
        }
        peripheral
            .discover_services()
            .await
            .map_err(|e| NetError::Bluetooth(format!("GATT discovery failed: {e}")))?;

        let services = peripheral.services();
        let service = services
            .iter()
            .find(|s| s.uuid == KONNEXT_BLE_SERVICE_UUID)
            .ok_or_else(|| {
                NetError::Bluetooth("peer does not expose Konnext blepipe GATT service".into())
            })?;

        let control_char = service
            .characteristics
            .iter()
            .find(|c| c.uuid == KONNEXT_BLE_CONTROL_CHAR_UUID)
            .cloned()
            .ok_or_else(|| {
                NetError::Bluetooth("missing Konnext BLE Control GATT characteristic".into())
            })?;
        let datagram_char = service
            .characteristics
            .iter()
            .find(|c| c.uuid == KONNEXT_BLE_DATAGRAM_CHAR_UUID)
            .cloned();
        let bulk_char = service
            .characteristics
            .iter()
            .find(|c| c.uuid == KONNEXT_BLE_BULK_CHAR_UUID)
            .cloned();

        peripheral
            .subscribe(&control_char)
            .await
            .map_err(|e| NetError::Bluetooth(format!("BLE Control subscribe failed: {e}")))?;
        if let Some(ref dc) = datagram_char {
            peripheral
                .subscribe(dc)
                .await
                .map_err(|e| NetError::Bluetooth(format!("BLE Datagram subscribe failed: {e}")))?;
        }
        if let Some(ref bc) = bulk_char {
            peripheral
                .subscribe(bc)
                .await
                .map_err(|e| NetError::Bluetooth(format!("BLE Bulk subscribe failed: {e}")))?;
        }

        let mtu = AttMtu::from_att_mtu(peripheral.mtu().max(MIN_ATT_MTU))?;
        let notifications = peripheral
            .notifications()
            .await
            .map_err(|e| NetError::Bluetooth(format!("BLE notification stream failed: {e}")))?;

        let (stream_tx, stream_rx) = mpsc::channel::<Vec<u8>>(128);
        let (dgram_tx, dgram_rx) = mpsc::channel::<Vec<u8>>(128);
        let demux_abort = spawn_gatt_notification_demux(
            notifications,
            mtu.max_chunk_bytes(),
            stream_tx,
            dgram_tx,
        );

        Ok(Self {
            peripheral,
            mtu,
            control_char,
            datagram_char,
            bulk_char,
            next_msg_id: AtomicU16::new(0),
            write_lock: Mutex::new(()),
            stream_rx: Mutex::new(stream_rx),
            dgram_rx: std::sync::Mutex::new(Some(dgram_rx)),
            demux_abort,
        })
    }

    #[must_use]
    pub const fn mtu(&self) -> AttMtu {
        self.mtu
    }

    fn take_datagram_bridge(self: &Arc<Self>) -> Option<OffNetDatagramBridge> {
        let dgram_char = self.datagram_char.clone()?;
        let rx = self.dgram_rx.lock().ok()?.take()?;

        let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(128);
        let link = Arc::clone(self);
        tokio::spawn(async move {
            let write_type = if dgram_char
                .properties
                .contains(CharPropFlags::WRITE_WITHOUT_RESPONSE)
            {
                WriteType::WithoutResponse
            } else {
                WriteType::WithResponse
            };
            while let Some(pkt) = out_rx.recv().await {
                let msg_id = link.next_msg_id.fetch_add(1, Ordering::Relaxed);
                if let Ok(chunks) = segment_att_pdu(msg_id, link.mtu.max_chunk_bytes(), &pkt) {
                    for chunk in chunks {
                        if link
                            .peripheral
                            .write(&dgram_char, &chunk, write_type)
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        });

        let sink: crate::offnet_session::DatagramOutboundSink = Arc::new(move |pkt: Vec<u8>| {
            out_tx
                .try_send(pkt)
                .map_err(|_| ProtoError::Transport("BLE datagram write queue full".into()))
        });

        Some(OffNetDatagramBridge {
            outbound_sink: sink,
            inbound_rx: rx,
        })
    }
}

fn spawn_gatt_notification_demux(
    mut notifications: std::pin::Pin<
        Box<dyn futures_util::Stream<Item = btleplug::api::ValueNotification> + Send>,
    >,
    max_chunk: usize,
    stream_tx: mpsc::Sender<Vec<u8>>,
    dgram_tx: mpsc::Sender<Vec<u8>>,
) -> AbortHandle {
    tokio::spawn(async move {
        let mut ctrl_reassembler = AttReassembler::new(MAX_OFFNET_WIRE_FRAME_BYTES, max_chunk);
        let mut dgram_reassembler = AttReassembler::new(MAX_OFFNET_WIRE_FRAME_BYTES, max_chunk);
        let mut bulk_reassembler = AttReassembler::new(MAX_OFFNET_WIRE_FRAME_BYTES, max_chunk);

        while let Some(note) = notifications.next().await {
            if note.uuid == KONNEXT_BLE_CONTROL_CHAR_UUID {
                if let Ok(Some(pdu)) = ctrl_reassembler.push_chunk(&note.value)
                    && stream_tx.send(pdu).await.is_err()
                {
                    break;
                }
            } else if note.uuid == KONNEXT_BLE_BULK_CHAR_UUID {
                if let Ok(Some(pdu)) = bulk_reassembler.push_chunk(&note.value)
                    && stream_tx.send(pdu).await.is_err()
                {
                    break;
                }
            } else if note.uuid == KONNEXT_BLE_DATAGRAM_CHAR_UUID
                && let Ok(Some(pdu)) = dgram_reassembler.push_chunk(&note.value)
            {
                let _ = dgram_tx.try_send(pdu);
            }
        }
    })
    .abort_handle()
}

impl OffNetPacketLink for BtleplugGattLink {
    async fn send_packet(&self, packet: Vec<u8>) -> Result<(), NetError> {
        let target_char = if packet.first().copied() == Some(OffNetLane::Bulk as u8) {
            self.bulk_char.as_ref().unwrap_or(&self.control_char)
        } else {
            &self.control_char
        };
        let msg_id = self.next_msg_id.fetch_add(1, Ordering::Relaxed);
        let chunks = segment_att_pdu(msg_id, self.mtu.max_chunk_bytes(), &packet)?;
        let _guard = self.write_lock.lock().await;
        for chunk in chunks {
            self.peripheral
                .write(target_char, &chunk, WriteType::WithResponse)
                .await
                .map_err(|e| NetError::Bluetooth(format!("BLE GATT write failed: {e}")))?;
        }
        Ok(())
    }

    async fn recv_packet(&self) -> Result<Vec<u8>, NetError> {
        let mut guard = self.stream_rx.lock().await;
        guard
            .recv()
            .await
            .ok_or_else(|| NetError::Bluetooth("BLE GATT notification stream closed".into()))
    }
}

pub struct BlePipeTransport {
    session: OffNetSession,
    att_mtu: AttMtu,
    /// Informational Bluetooth address only — NEVER grants trust or capabilities.
    peer_bt_address: Option<String>,
}

impl BlePipeTransport {
    pub async fn handshake_link<L>(
        link: Arc<L>,
        config: OffNetSessionConfig,
        att_mtu: AttMtu,
        peer_bt_address: Option<String>,
    ) -> Result<Self, NetError>
    where
        L: OffNetPacketLink + 'static,
    {
        if config.transport != TransportKind::BleGatt {
            return Err(NetError::Bluetooth(
                "BlePipeTransport requires TransportKind::BleGatt".into(),
            ));
        }
        let session = OffNetSession::handshake_packet_link(link, config).await?;
        Ok(Self {
            session,
            att_mtu,
            peer_bt_address,
        })
    }

    pub async fn connect_peripheral(
        peripheral: Peripheral,
        config: OffNetSessionConfig,
    ) -> Result<Self, NetError> {
        if config.transport != TransportKind::BleGatt {
            return Err(NetError::Bluetooth(
                "BlePipeTransport requires TransportKind::BleGatt".into(),
            ));
        }
        let peer_bt_address = Some(peripheral.address().to_string());
        let link = Arc::new(BtleplugGattLink::connect(peripheral).await?);
        let att_mtu = link.mtu();
        let auth = perform_offnet_handshake(link.as_ref(), &config).await?;
        let dgram_bridge = link.take_datagram_bridge();
        let session = OffNetSession::start_with_authenticated(auth, &link, dgram_bridge);
        Ok(Self {
            session,
            att_mtu,
            peer_bt_address,
        })
    }

    #[must_use]
    pub const fn att_mtu(&self) -> u16 {
        self.att_mtu.att_mtu()
    }

    #[must_use]
    pub fn peer_bt_address(&self) -> Option<&str> {
        self.peer_bt_address.as_deref()
    }

    #[must_use]
    pub fn rejected_frames_count(&self) -> u64 {
        self.session.rejected_frames_count()
    }

    pub async fn recv_bulk(&self) -> Result<Bytes, ProtoError> {
        self.session.recv_bulk().await
    }
}

impl PeerTransport for BlePipeTransport {
    fn info(&self) -> &PeerSessionInfo {
        self.session.info()
    }

    fn transport_kind(&self) -> TransportKind {
        TransportKind::BleGatt
    }

    fn send_control(
        &self,
        envelope: &Envelope,
    ) -> impl Future<Output = Result<(), ProtoError>> + Send {
        self.session.send_control(envelope)
    }

    fn recv_control(&self) -> impl Future<Output = Result<Envelope, ProtoError>> + Send {
        self.session.recv_control()
    }

    fn send_datagram(&self, datagram: &KvmDatagram) -> Result<(), ProtoError> {
        self.session.send_datagram(datagram)
    }

    fn recv_datagram(&self) -> impl Future<Output = Result<KvmDatagram, ProtoError>> + Send {
        self.session.recv_datagram()
    }

    fn send_bulk(&self, payload: Bytes) -> impl Future<Output = Result<(), ProtoError>> + Send {
        self.session.send_bulk(payload)
    }
}
