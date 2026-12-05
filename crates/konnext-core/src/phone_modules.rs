//! Phase 3 phone-scoped subsystems, incremental BLAKE3 photo backup, call media auto-pause/resume,
//! pinch-zoom touchpad math, PhoneNet/USB-ADB driver seams, and strict capability teardown.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use konnext_net::phonenet::{PhoneNetExitForwarder, PhoneNetLocalProxy, PhoneNetSsrfPolicy};
use konnext_net::usb_adb::{AdbClient, AdbDeviceEntry, UsbKeyboardPassthrough, verify_apk_blake3};
use konnext_platform::audio_media::{control_now_playing, list_now_playing};
use konnext_platform::shared_root::SharedRoot;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::{MprisAction, MprisControlCommand, MprisNowPlaying};
use konnext_proto::message::{Envelope, PeerOs};
use konnext_proto::mobile::{
    ApkPushOffer, CallActionCommand, CallLogEntry, CallState, CallStateEvent,
    LaunchPhoneAppCommand, MAX_CALL_LOG_ENTRIES, MAX_PHONE_APPS, MAX_PHONENET_TUNNELS,
    MAX_PHOTO_GALLERY_ITEMS, MAX_SMS_MESSAGES_PER_PAGE, MAX_SMS_THREADS_PER_PAGE,
    MessagingAppReply, MobileApkFlavor, MobilePeerProfile, PhoneAppInfo, PhoneNetClose,
    PhoneNetOpen, PhoneNetStatus, PhoneStorageSummary, PhoneTouchEvent, PhotoBackupDeltaRequest,
    PhotoBackupManifest, PhotoGalleryPage, PhotoItemMeta, PhotoThumbnailChunk, SendSmsCommand,
    SmsMessageEntry, SmsThreadSummary, UsbKeyboardHidEvent, WirelessDebugPairSpec,
};
use konnext_proto::{Capability, CapabilitySet};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::engine::{EngineEvent, PeerSession};
use crate::error::CoreError;

pub const PHONE_SCREEN_MIN_ZOOM: f32 = 1.0;
pub const PHONE_SCREEN_MAX_ZOOM: f32 = 5.0;
pub const SUPPORTED_USB_ISO_LAYOUTS: &[&str] =
    &["US", "UK", "DE", "FR", "ES", "PT-BR", "RU", "TR", "JP"];
const PHOTO_PART_SUFFIX: &str = ".konnext.part";
const MAX_STORED_SMS_THREADS: usize = MAX_SMS_THREADS_PER_PAGE;
const MAX_STORED_SMS_MESSAGES: usize = MAX_SMS_MESSAGES_PER_PAGE * 4;
const MAX_STORED_CALL_LOGS: usize = MAX_CALL_LOG_ENTRIES;
const MAX_STORED_PHOTOS: usize = MAX_PHOTO_GALLERY_ITEMS * 4;
const MAX_STORED_THUMBNAILS: usize = 64;

/// Returns `true` for phone OS peers (`Android` or `Ios`, excluding `AndroidTv` and desktops).
#[must_use]
pub const fn is_phone_os(os: PeerOs) -> bool {
    matches!(os, PeerOs::Android | PeerOs::Ios)
}

/// Validates and normalizes an ISO keyboard layout tag (`"US"`, `"DE"`, etc.).
#[must_use]
pub fn is_supported_usb_iso_layout(layout: &str) -> bool {
    UsbKeyboardPassthrough::validate_iso_layout(layout).is_ok()
}

fn is_safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':', '\0'])
        && !s.chars().any(char::is_control)
}

fn hash_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(fs::File::open(path)?)?;
    Ok(*hasher.finalize().as_bytes())
}

// ---------------------------------------------------------------------------
// Pinch-Zoom Touchpad (v3.3.2)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinchZoomState {
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
}

impl Default for PinchZoomState {
    fn default() -> Self {
        Self {
            zoom: PHONE_SCREEN_MIN_ZOOM,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }
}

impl PinchZoomState {
    #[must_use]
    pub fn max_pan_for_zoom(zoom: f32) -> f32 {
        let z = if zoom.is_finite() {
            zoom.clamp(PHONE_SCREEN_MIN_ZOOM, PHONE_SCREEN_MAX_ZOOM)
        } else {
            PHONE_SCREEN_MIN_ZOOM
        };
        ((z - 1.0) / (2.0 * z)).max(0.0)
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = if zoom.is_finite() {
            zoom.clamp(PHONE_SCREEN_MIN_ZOOM, PHONE_SCREEN_MAX_ZOOM)
        } else {
            PHONE_SCREEN_MIN_ZOOM
        };
        self.clamp_pan();
    }

    pub fn apply_pinch_delta(&mut self, scale_factor: f32) {
        let factor = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        self.set_zoom(self.zoom * factor);
    }

    pub fn pan_by(&mut self, delta_horiz: f32, delta_vert: f32) {
        if delta_horiz.is_finite() {
            self.pan_x += delta_horiz;
        }
        if delta_vert.is_finite() {
            self.pan_y += delta_vert;
        }
        self.clamp_pan();
    }

    pub fn reset(&mut self) {
        self.zoom = PHONE_SCREEN_MIN_ZOOM;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    fn clamp_pan(&mut self) {
        let bound = Self::max_pan_for_zoom(self.zoom);
        self.pan_x = if self.pan_x.is_finite() {
            self.pan_x.clamp(-bound, bound)
        } else {
            0.0
        };
        self.pan_y = if self.pan_y.is_finite() {
            self.pan_y.clamp(-bound, bound)
        } else {
            0.0
        };
    }

    #[must_use]
    pub fn map_touch_norm(&self, pad_x: f32, pad_y: f32) -> (f32, f32) {
        let px = if pad_x.is_finite() {
            pad_x.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let py = if pad_y.is_finite() {
            pad_y.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let rx = (0.5 + self.pan_x + (px - 0.5) / self.zoom).clamp(0.0, 1.0);
        let ry = (0.5 + self.pan_y + (py - 0.5) / self.zoom).clamp(0.0, 1.0);
        (rx, ry)
    }

    #[must_use]
    pub fn to_pinch_event(&self, center_x: f32, center_y: f32, velocity: f32) -> PhoneTouchEvent {
        PhoneTouchEvent::PinchZoom {
            center_x_norm: center_x.clamp(0.0, 1.0),
            center_y_norm: center_y.clamp(0.0, 1.0),
            scale: self
                .zoom
                .clamp(PHONE_SCREEN_MIN_ZOOM, PHONE_SCREEN_MAX_ZOOM),
            velocity: if velocity.is_finite() {
                velocity.clamp(-100.0, 100.0)
            } else {
                0.0
            },
        }
    }
}

// ---------------------------------------------------------------------------
// v3.3 Incremental BLAKE3 Photo Backup Engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoBackupRecord {
    pub photo_id: String,
    pub album: String,
    pub filename: String,
    pub size: u64,
    pub blake3_hash: [u8; 32],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PhotoBackupStateFile {
    backup_root: Option<PathBuf>,
    selected_albums: Vec<String>,
    records: BTreeMap<String, PhotoBackupRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoBackupPlan {
    pub delta_request: Option<PhotoBackupDeltaRequest>,
    pub skipped_count: usize,
    pub pending_count: usize,
}

#[derive(Debug)]
pub struct PhotoBackupEngine {
    state_path: PathBuf,
    state: PhotoBackupStateFile,
}

impl PhotoBackupEngine {
    pub fn load_or_init(state_dir: &Path) -> Result<Self, CoreError> {
        fs::create_dir_all(state_dir)?;
        let state_path = state_dir.join("photo_backup.json");
        let state = match fs::read(&state_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => PhotoBackupStateFile {
                backup_root: None,
                selected_albums: vec!["Camera".to_string()],
                records: BTreeMap::new(),
            },
            Err(e) => return Err(e.into()),
        };
        Ok(Self { state_path, state })
    }

    pub fn save(&self) -> Result<(), CoreError> {
        let tmp = self.state_path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&self.state)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.state_path)?;
        Ok(())
    }

    pub fn set_backup_root(&mut self, root: &Path) -> Result<(), CoreError> {
        fs::create_dir_all(root)?;
        let canonical = fs::canonicalize(root)?;
        if !canonical.is_dir() {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "photo backup root is not a directory",
            )));
        }
        self.state.backup_root = Some(canonical);
        self.save()
    }

    #[must_use]
    pub fn backup_root(&self) -> Option<&Path> {
        self.state.backup_root.as_deref()
    }

    #[must_use]
    pub fn selected_albums(&self) -> &[String] {
        &self.state.selected_albums
    }

    pub fn set_selected_albums(&mut self, albums: Vec<String>) -> Result<(), CoreError> {
        self.state.selected_albums = albums.into_iter().filter(|a| is_safe_segment(a)).collect();
        self.save()
    }

    #[must_use]
    pub fn synced_count(&self) -> usize {
        self.state.records.len()
    }

    fn open_sandbox(&self) -> Result<SharedRoot, CoreError> {
        let root = self.state.backup_root.as_deref().ok_or_else(|| {
            CoreError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "choose a photo backup destination folder first",
            ))
        })?;
        SharedRoot::open(root, false).map_err(|e| CoreError::Io(io::Error::other(e.to_string())))
    }

    pub fn plan_manifest(
        &self,
        manifest: &PhotoBackupManifest,
    ) -> Result<PhotoBackupPlan, CoreError> {
        manifest.validate()?;
        if !is_safe_segment(&manifest.album) {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe album name in PhotoBackupManifest",
            )));
        }
        let sandbox = self.open_sandbox()?;
        let mut skipped_count = 0usize;
        let mut missing_photo_ids = Vec::new();

        for item in &manifest.items {
            item.validate()?;
            if item.album != manifest.album
                || !is_safe_segment(&item.album)
                || !is_safe_segment(&item.filename)
            {
                return Err(CoreError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsafe photo path metadata in manifest",
                )));
            }
            let rel = format!("{}/{}", item.album, item.filename);
            let dest = sandbox.resolve(&rel).map_err(|e| {
                CoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))
            })?;

            let already_synced = fs::symlink_metadata(&dest).is_ok_and(|md| {
                !md.file_type().is_symlink()
                    && md.is_file()
                    && md.len() == item.size
                    && hash_file(&dest).ok() == Some(item.blake3_hash)
            });
            if already_synced {
                skipped_count += 1;
            } else {
                missing_photo_ids.push(item.id.clone());
            }
        }

        let pending_count = missing_photo_ids.len();
        let delta_request = if missing_photo_ids.is_empty() {
            None
        } else {
            let req = PhotoBackupDeltaRequest {
                album: manifest.album.clone(),
                missing_photo_ids,
                transfer_id: Uuid::new_v4(),
            };
            req.validate()?;
            Some(req)
        };
        Ok(PhotoBackupPlan {
            delta_request,
            skipped_count,
            pending_count,
        })
    }

    pub fn write_verified_photo(
        &mut self,
        item: &PhotoItemMeta,
        bytes: &[u8],
    ) -> Result<PathBuf, CoreError> {
        item.validate()?;
        if !is_safe_segment(&item.album) || !is_safe_segment(&item.filename) {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe album or filename in photo backup",
            )));
        }
        if bytes.len() as u64 != item.size || *blake3::hash(bytes).as_bytes() != item.blake3_hash {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "photo payload size or BLAKE3 digest mismatch",
            )));
        }

        let sandbox = self.open_sandbox()?;
        let rel = format!("{}/{}", item.album, item.filename);
        let dest = sandbox.resolve(&rel).map_err(|e| {
            CoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))
        })?;
        let part_rel = format!("{rel}{PHOTO_PART_SUFFIX}");
        let part_path = sandbox.resolve(&part_rel).map_err(|e| {
            CoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))
        })?;

        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&part_path, bytes)?;
        fs::rename(&part_path, &dest)?;

        self.state.records.insert(
            rel,
            PhotoBackupRecord {
                photo_id: item.id.clone(),
                album: item.album.clone(),
                filename: item.filename.clone(),
                size: item.size,
                blake3_hash: item.blake3_hash,
            },
        );
        self.save()?;
        Ok(dest)
    }

    pub fn trash_removed_photos(
        &mut self,
        album: &str,
        live_filenames: &[String],
    ) -> Result<Vec<PathBuf>, CoreError> {
        if !is_safe_segment(album) || live_filenames.iter().any(|f| !is_safe_segment(f)) {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe album or filename when pruning photo backup",
            )));
        }
        let sandbox = self.open_sandbox()?;
        let album_dir = sandbox.resolve(album).map_err(|e| {
            CoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))
        })?;
        if !album_dir.is_dir() {
            return Ok(Vec::new());
        }

        let keep: HashSet<&str> = live_filenames.iter().map(String::as_str).collect();
        let mut trashed = Vec::new();
        for entry in fs::read_dir(&album_dir)? {
            let entry = entry?;
            let raw_name = entry.file_name();
            let Some(name) = raw_name.to_str() else {
                continue;
            };
            if name.ends_with(PHOTO_PART_SUFFIX) || !is_safe_segment(name) || keep.contains(name) {
                continue;
            }
            let kind = entry.file_type()?;
            if !kind.is_file() {
                continue;
            }
            let rel = format!("{album}/{name}");
            sandbox
                .trash(&rel)
                .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
            self.state.records.remove(&rel);
            trashed.push(entry.path());
        }
        if !trashed.is_empty() {
            self.save()?;
        }
        Ok(trashed)
    }

    pub fn trash_photo(&mut self, album: &str, filename: &str) -> Result<(), CoreError> {
        if !is_safe_segment(album) || !is_safe_segment(filename) {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe album or filename when trashing photo",
            )));
        }
        let sandbox = self.open_sandbox()?;
        let rel = format!("{album}/{filename}");
        sandbox
            .trash(&rel)
            .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
        self.state.records.remove(&rel);
        self.save()
    }
}

// ---------------------------------------------------------------------------
// Real Driver Seams (Wired cleanly by default + replaceable by Wave 3)
// ---------------------------------------------------------------------------

pub trait CallMediaDriver: Send + Sync {
    fn list_players(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<MprisNowPlaying>, CoreError>> + Send + '_>>;

    fn control_player(
        &self,
        cmd: MprisControlCommand,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send + '_>>;
}

#[derive(Debug, Default)]
pub struct DefaultCallMediaDriver;

impl CallMediaDriver for DefaultCallMediaDriver {
    fn list_players(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<MprisNowPlaying>, CoreError>> + Send + '_>> {
        Box::pin(async {
            list_now_playing()
                .await
                .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))
        })
    }

    fn control_player(
        &self,
        cmd: MprisControlCommand,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send + '_>> {
        Box::pin(async move {
            control_now_playing(&cmd)
                .await
                .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))
        })
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait PhoneNetDriver: Send + Sync {
    fn authorize_open(
        &self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        open: &PhoneNetOpen,
    ) -> Result<(), CoreError>;

    fn open_tunnel(
        &self,
        peer_fp: CertFingerprint,
        stream_id: Uuid,
    ) -> Result<PhoneNetStatus, CoreError>;

    fn record_traffic(
        &self,
        peer_fp: CertFingerprint,
        stream_id: Uuid,
        tx_bytes: u64,
        rx_bytes: u64,
    ) -> Result<PhoneNetStatus, CoreError>;

    fn close_tunnel(&self, peer_fp: CertFingerprint, stream_id: Uuid) -> PhoneNetStatus;

    fn set_enabled(&self, peer_fp: CertFingerprint, enabled: bool) -> PhoneNetStatus;

    fn status(&self, peer_fp: CertFingerprint) -> PhoneNetStatus;

    fn proxy_addr(&self, peer_fp: CertFingerprint) -> Option<SocketAddr>;

    fn teardown_peer(&self, peer_fp: CertFingerprint);

    fn start_local_proxy(
        &self,
        peer_fp: CertFingerprint,
        sess: PeerSession,
        ev_tx: mpsc::UnboundedSender<EngineEvent>,
    ) -> BoxFuture<'_, Result<(SocketAddr, PhoneNetStatus), CoreError>>;

    fn route_inbound(
        &self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        cellular_connected: bool,
        env: Envelope,
        sess: PeerSession,
        ev_tx: mpsc::UnboundedSender<EngineEvent>,
    ) -> BoxFuture<'_, Result<Option<PhoneNetStatus>, CoreError>>;

    fn sync_caps_async(
        &self,
        peer_fp: CertFingerprint,
        caps: CapabilitySet,
    ) -> BoxFuture<'_, PhoneNetStatus>;

    fn teardown_peer_async(&self, peer_fp: CertFingerprint) -> BoxFuture<'_, PhoneNetStatus>;
}

struct ProxyRuntimeHandle {
    local_addr: SocketAddr,
    inbound_tx: mpsc::Sender<Envelope>,
    proxy: Option<PhoneNetLocalProxy>,
    pump_task: JoinHandle<()>,
}

struct ExitRuntimeHandle {
    caps: Arc<RwLock<CapabilitySet>>,
    inbound_tx: mpsc::Sender<Envelope>,
    outbound_tx: mpsc::Sender<Envelope>,
    forwarder: Option<PhoneNetExitForwarder>,
    pump_task: JoinHandle<()>,
}

#[derive(Default)]
struct PeerNetTunnelBook {
    active: bool,
    cellular_connected: bool,
    streams: HashSet<Uuid>,
    proxy_streams: HashSet<Uuid>,
    exit_streams: HashSet<Uuid>,
    bytes_tx: u64,
    bytes_rx: u64,
    proxy: Option<ProxyRuntimeHandle>,
    exit: Option<ExitRuntimeHandle>,
}

impl PeerNetTunnelBook {
    fn to_status(&self) -> PhoneNetStatus {
        PhoneNetStatus {
            active: self.active,
            cellular_connected: self.cellular_connected,
            active_tunnels: u16::try_from(self.streams.len()).unwrap_or(MAX_PHONENET_TUNNELS),
            bytes_tx: self.bytes_tx,
            bytes_rx: self.bytes_rx,
        }
    }

    fn take_runtimes(&mut self) -> (Option<ProxyRuntimeHandle>, Option<ExitRuntimeHandle>) {
        (self.proxy.take(), self.exit.take())
    }
}

#[derive(Debug, Clone)]
pub struct DefaultPhoneNetDriver {
    ssrf_policy: PhoneNetSsrfPolicy,
    peers: Arc<Mutex<HashMap<CertFingerprint, PeerNetTunnelBook>>>,
}

impl std::fmt::Debug for PeerNetTunnelBook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerNetTunnelBook")
            .field("active", &self.active)
            .field("cellular_connected", &self.cellular_connected)
            .field("streams", &self.streams.len())
            .field("bytes_tx", &self.bytes_tx)
            .field("bytes_rx", &self.bytes_rx)
            .finish_non_exhaustive()
    }
}

impl Default for DefaultPhoneNetDriver {
    fn default() -> Self {
        Self::with_ssrf_policy(PhoneNetSsrfPolicy::strict())
    }
}

impl DefaultPhoneNetDriver {
    #[must_use]
    pub fn with_ssrf_policy(ssrf_policy: PhoneNetSsrfPolicy) -> Self {
        Self {
            ssrf_policy,
            peers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn lock_peers(&self) -> std::sync::MutexGuard<'_, HashMap<CertFingerprint, PeerNetTunnelBook>> {
        self.peers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record_outbound_proxy_frame(
        peers: &Arc<Mutex<HashMap<CertFingerprint, PeerNetTunnelBook>>>,
        peer_fp: CertFingerprint,
        env: &Envelope,
    ) -> PhoneNetStatus {
        let mut guard = peers.lock().unwrap_or_else(PoisonError::into_inner);
        let book = guard.entry(peer_fp).or_default();
        match env {
            Envelope::PhoneNetOpen(open) => {
                if book.streams.len() < usize::from(MAX_PHONENET_TUNNELS) {
                    book.proxy_streams.insert(open.stream_id);
                    book.streams.insert(open.stream_id);
                }
                book.active = true;
            }
            Envelope::PhoneNetData(data) => {
                book.bytes_tx = book
                    .bytes_tx
                    .saturating_add(u64::try_from(data.data.len()).unwrap_or(0));
            }
            Envelope::PhoneNetClose(close) => {
                book.proxy_streams.remove(&close.stream_id);
                book.streams.remove(&close.stream_id);
            }
            _ => {}
        }
        book.to_status()
    }

    fn record_outbound_exit_frame(
        peers: &Arc<Mutex<HashMap<CertFingerprint, PeerNetTunnelBook>>>,
        peer_fp: CertFingerprint,
        env: &Envelope,
    ) -> PhoneNetStatus {
        let mut guard = peers.lock().unwrap_or_else(PoisonError::into_inner);
        let book = guard.entry(peer_fp).or_default();
        match env {
            Envelope::PhoneNetData(data) => {
                book.bytes_rx = book
                    .bytes_rx
                    .saturating_add(u64::try_from(data.data.len()).unwrap_or(0));
            }
            Envelope::PhoneNetClose(close) => {
                book.exit_streams.remove(&close.stream_id);
                book.streams.remove(&close.stream_id);
            }
            Envelope::PhoneNetStatus(st) => {
                book.active = st.active;
                book.cellular_connected = st.cellular_connected;
            }
            _ => {}
        }
        book.to_status()
    }

    async fn shutdown_runtimes(
        proxy_opt: Option<ProxyRuntimeHandle>,
        exit_opt: Option<ExitRuntimeHandle>,
    ) {
        if let Some(mut p) = proxy_opt {
            p.pump_task.abort();
            let _ = p.pump_task.await;
            if let Some(proxy) = p.proxy.take() {
                proxy.shutdown().await;
            }
        }
        if let Some(mut e) = exit_opt {
            if let Some(fwd) = e.forwarder.as_ref() {
                fwd.enforce_capabilities(&e.outbound_tx).await;
            }
            e.pump_task.abort();
            let _ = e.pump_task.await;
            if let Some(fwd) = e.forwarder.take() {
                fwd.shutdown().await;
            }
        }
    }
}

enum PhoneNetRouteTarget {
    Proxy(mpsc::Sender<Envelope>, PhoneNetStatus),
    ExitOpen(PhoneNetOpen),
    ExitForward(Option<mpsc::Sender<Envelope>>, PhoneNetStatus),
    StatusOnly(Option<mpsc::Sender<Envelope>>, PhoneNetStatus),
    Ignored,
}

fn classify_inbound_phonenet(book: &mut PeerNetTunnelBook, env: &Envelope) -> PhoneNetRouteTarget {
    match env {
        Envelope::PhoneNetStatus(st) => {
            book.cellular_connected = st.cellular_connected;
            if book.proxy.is_none() && book.exit.is_none() {
                book.active = st.active;
            }
            let proxy_tx = book.proxy.as_ref().map(|p| p.inbound_tx.clone());
            PhoneNetRouteTarget::StatusOnly(proxy_tx, book.to_status())
        }
        Envelope::PhoneNetData(data) => {
            let to_proxy = book.proxy_streams.contains(&data.stream_id)
                || (book.proxy.is_some() && !book.exit_streams.contains(&data.stream_id));
            if to_proxy && let Some(proxy) = book.proxy.as_ref() {
                book.bytes_rx = book
                    .bytes_rx
                    .saturating_add(u64::try_from(data.data.len()).unwrap_or(0));
                PhoneNetRouteTarget::Proxy(proxy.inbound_tx.clone(), book.to_status())
            } else {
                book.bytes_tx = book
                    .bytes_tx
                    .saturating_add(u64::try_from(data.data.len()).unwrap_or(0));
                let exit_tx = book.exit.as_ref().map(|e| e.inbound_tx.clone());
                PhoneNetRouteTarget::ExitForward(exit_tx, book.to_status())
            }
        }
        Envelope::PhoneNetClose(close) => {
            let to_proxy = book.proxy_streams.contains(&close.stream_id)
                || (book.proxy.is_some() && !book.exit_streams.contains(&close.stream_id));
            if to_proxy && let Some(proxy) = book.proxy.as_ref() {
                book.proxy_streams.remove(&close.stream_id);
                book.streams.remove(&close.stream_id);
                PhoneNetRouteTarget::Proxy(proxy.inbound_tx.clone(), book.to_status())
            } else {
                book.exit_streams.remove(&close.stream_id);
                book.streams.remove(&close.stream_id);
                let exit_tx = book.exit.as_ref().map(|e| e.inbound_tx.clone());
                PhoneNetRouteTarget::ExitForward(exit_tx, book.to_status())
            }
        }
        Envelope::PhoneNetOpen(open) => {
            book.active = true;
            book.exit_streams.insert(open.stream_id);
            book.streams.insert(open.stream_id);
            PhoneNetRouteTarget::ExitOpen(open.clone())
        }
        _ => PhoneNetRouteTarget::Ignored,
    }
}

fn open_or_reuse_exit_forwarder(
    peers: &Arc<Mutex<HashMap<CertFingerprint, PeerNetTunnelBook>>>,
    peer_fp: CertFingerprint,
    granted: CapabilitySet,
    policy: PhoneNetSsrfPolicy,
    cellular_connected: bool,
    sess: PeerSession,
    ev_tx: mpsc::UnboundedSender<EngineEvent>,
) -> (mpsc::Sender<Envelope>, PhoneNetStatus) {
    let mut guard = peers.lock().unwrap_or_else(PoisonError::into_inner);
    let book = guard.entry(peer_fp).or_default();
    if let Some(exit) = book.exit.as_ref() {
        if let Ok(mut w) = exit.caps.write() {
            *w = granted;
        }
        return (exit.inbound_tx.clone(), book.to_status());
    }
    let caps_lock = Arc::new(RwLock::new(granted));
    let (exit_in_tx, exit_in_rx) = mpsc::channel::<Envelope>(128);
    let (exit_out_tx, mut exit_out_rx) = mpsc::channel::<Envelope>(128);
    let forwarder = PhoneNetExitForwarder::spawn(
        Arc::clone(&caps_lock),
        policy,
        cellular_connected,
        exit_in_rx,
        exit_out_tx.clone(),
    );
    let peers_pump = Arc::clone(peers);
    let pump_task = tokio::spawn(async move {
        while let Some(out_env) = exit_out_rx.recv().await {
            let status =
                DefaultPhoneNetDriver::record_outbound_exit_frame(&peers_pump, peer_fp, &out_env);
            let _ = ev_tx.send(EngineEvent::PhoneNetStatusUpdated { peer_fp, status });
            if sess.send_control(&out_env).await.is_err() {
                break;
            }
        }
    });
    book.exit = Some(ExitRuntimeHandle {
        caps: caps_lock,
        inbound_tx: exit_in_tx.clone(),
        outbound_tx: exit_out_tx,
        forwarder: Some(forwarder),
        pump_task,
    });
    (exit_in_tx, book.to_status())
}

impl PhoneNetDriver for DefaultPhoneNetDriver {
    fn authorize_open(
        &self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        open: &PhoneNetOpen,
    ) -> Result<(), CoreError> {
        granted.require(Capability::PhoneNet)?;
        open.validate()?;
        self.ssrf_policy
            .check_host_literal(&open.target_host, open.target_port)
            .map_err(|e| {
                CoreError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    e.to_string(),
                ))
            })?;
        let guard = self.lock_peers();
        if let Some(book) = guard.get(&peer_fp)
            && !book.streams.contains(&open.stream_id)
            && book.streams.len() >= usize::from(MAX_PHONENET_TUNNELS)
        {
            return Err(CoreError::Io(io::Error::other(
                "PhoneNet tunnel limit reached",
            )));
        }
        Ok(())
    }

    fn open_tunnel(
        &self,
        peer_fp: CertFingerprint,
        stream_id: Uuid,
    ) -> Result<PhoneNetStatus, CoreError> {
        let mut guard = self.lock_peers();
        let book = guard.entry(peer_fp).or_default();
        if !book.streams.contains(&stream_id)
            && book.streams.len() >= usize::from(MAX_PHONENET_TUNNELS)
        {
            return Err(CoreError::Io(io::Error::other(
                "PhoneNet tunnel limit reached",
            )));
        }
        book.active = true;
        book.streams.insert(stream_id);
        Ok(book.to_status())
    }

    fn record_traffic(
        &self,
        peer_fp: CertFingerprint,
        stream_id: Uuid,
        tx_bytes: u64,
        rx_bytes: u64,
    ) -> Result<PhoneNetStatus, CoreError> {
        let mut guard = self.lock_peers();
        let book = guard.get_mut(&peer_fp).ok_or_else(|| {
            CoreError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "PhoneNet peer has no active tunnel",
            ))
        })?;
        if !book.streams.contains(&stream_id) {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "unsolicited PhoneNetData stream_id",
            )));
        }
        book.bytes_tx = book.bytes_tx.saturating_add(tx_bytes);
        book.bytes_rx = book.bytes_rx.saturating_add(rx_bytes);
        Ok(book.to_status())
    }

    fn close_tunnel(&self, peer_fp: CertFingerprint, stream_id: Uuid) -> PhoneNetStatus {
        let mut guard = self.lock_peers();
        let book = guard.entry(peer_fp).or_default();
        book.streams.remove(&stream_id);
        book.proxy_streams.remove(&stream_id);
        book.exit_streams.remove(&stream_id);
        book.to_status()
    }

    fn set_enabled(&self, peer_fp: CertFingerprint, enabled: bool) -> PhoneNetStatus {
        let (st, to_stop) = {
            let mut guard = self.lock_peers();
            let book = guard.entry(peer_fp).or_default();
            book.active = enabled;
            let to_stop = if enabled {
                (None, None)
            } else {
                book.streams.clear();
                book.proxy_streams.clear();
                book.exit_streams.clear();
                book.take_runtimes()
            };
            (book.to_status(), to_stop)
        };
        if (to_stop.0.is_some() || to_stop.1.is_some())
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(Self::shutdown_runtimes(to_stop.0, to_stop.1));
        }
        st
    }

    fn status(&self, peer_fp: CertFingerprint) -> PhoneNetStatus {
        self.lock_peers().get(&peer_fp).map_or(
            PhoneNetStatus {
                active: false,
                cellular_connected: false,
                active_tunnels: 0,
                bytes_tx: 0,
                bytes_rx: 0,
            },
            PeerNetTunnelBook::to_status,
        )
    }

    fn proxy_addr(&self, peer_fp: CertFingerprint) -> Option<SocketAddr> {
        self.lock_peers()
            .get(&peer_fp)
            .and_then(|b| b.proxy.as_ref().map(|p| p.local_addr))
    }

    fn teardown_peer(&self, peer_fp: CertFingerprint) {
        let taken = self
            .lock_peers()
            .remove(&peer_fp)
            .map(|mut b| b.take_runtimes());
        if let Some((p, e)) = taken
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(Self::shutdown_runtimes(p, e));
        }
    }

    fn start_local_proxy(
        &self,
        peer_fp: CertFingerprint,
        sess: PeerSession,
        ev_tx: mpsc::UnboundedSender<EngineEvent>,
    ) -> BoxFuture<'_, Result<(SocketAddr, PhoneNetStatus), CoreError>> {
        let peers = Arc::clone(&self.peers);
        Box::pin(async move {
            let prev_proxy = {
                let mut guard = peers.lock().unwrap_or_else(PoisonError::into_inner);
                guard.get_mut(&peer_fp).and_then(|b| b.proxy.take())
            };
            Self::shutdown_runtimes(prev_proxy, None).await;

            let (proxy_out_tx, mut proxy_out_rx) = mpsc::channel::<Envelope>(128);
            let (proxy_in_tx, proxy_in_rx) = mpsc::channel::<Envelope>(128);
            let proxy = PhoneNetLocalProxy::spawn(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
                proxy_out_tx,
                proxy_in_rx,
            )
            .await
            .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
            let local_addr = proxy.local_addr();

            let peers_pump = Arc::clone(&peers);
            let pump_task = tokio::spawn(async move {
                while let Some(env) = proxy_out_rx.recv().await {
                    let status = Self::record_outbound_proxy_frame(&peers_pump, peer_fp, &env);
                    let _ = ev_tx.send(EngineEvent::PhoneNetStatusUpdated { peer_fp, status });
                    if sess.send_control(&env).await.is_err() {
                        break;
                    }
                }
            });

            let status = {
                let mut guard = peers.lock().unwrap_or_else(PoisonError::into_inner);
                let book = guard.entry(peer_fp).or_default();
                book.active = true;
                book.proxy = Some(ProxyRuntimeHandle {
                    local_addr,
                    inbound_tx: proxy_in_tx,
                    proxy: Some(proxy),
                    pump_task,
                });
                book.to_status()
            };
            Ok((local_addr, status))
        })
    }

    fn route_inbound(
        &self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        cellular_connected: bool,
        env: Envelope,
        sess: PeerSession,
        ev_tx: mpsc::UnboundedSender<EngineEvent>,
    ) -> BoxFuture<'_, Result<Option<PhoneNetStatus>, CoreError>> {
        let peers = Arc::clone(&self.peers);
        let policy = self.ssrf_policy.clone();
        Box::pin(async move {
            if let Envelope::PhoneNetOpen(ref open) = env {
                if let Err(err) = self.authorize_open(peer_fp, granted, open) {
                    let _ = sess
                        .send_control(&Envelope::PhoneNetClose(PhoneNetClose {
                            stream_id: open.stream_id,
                            reason: Some(err.to_string()),
                        }))
                        .await;
                    return Err(err);
                }
            } else {
                granted.require(Capability::PhoneNet)?;
            }

            let target = {
                let mut guard = peers.lock().unwrap_or_else(PoisonError::into_inner);
                let book = guard.entry(peer_fp).or_default();
                classify_inbound_phonenet(book, &env)
            };

            match target {
                PhoneNetRouteTarget::Ignored => Ok(None),
                PhoneNetRouteTarget::StatusOnly(proxy_tx, st) => {
                    if let Some(tx) = proxy_tx {
                        let _ = tx.send(env).await;
                    }
                    Ok(Some(st))
                }
                PhoneNetRouteTarget::Proxy(tx, st)
                | PhoneNetRouteTarget::ExitForward(Some(tx), st) => {
                    let _ = tx.send(env).await;
                    Ok(Some(st))
                }
                PhoneNetRouteTarget::ExitForward(None, _) => Err(CoreError::Io(io::Error::new(
                    io::ErrorKind::NotFound,
                    "unsolicited PhoneNet frame for unknown exit stream",
                ))),
                PhoneNetRouteTarget::ExitOpen(open) => {
                    let (exit_tx, st) = open_or_reuse_exit_forwarder(
                        &peers,
                        peer_fp,
                        granted,
                        policy,
                        cellular_connected,
                        sess,
                        ev_tx,
                    );
                    let _ = exit_tx.send(Envelope::PhoneNetOpen(open)).await;
                    Ok(Some(st))
                }
            }
        })
    }

    fn sync_caps_async(
        &self,
        peer_fp: CertFingerprint,
        caps: CapabilitySet,
    ) -> BoxFuture<'_, PhoneNetStatus> {
        let peers = Arc::clone(&self.peers);
        Box::pin(async move {
            let (taken, st) = {
                let mut guard = peers.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(book) = guard.get_mut(&peer_fp) else {
                    return PhoneNetStatus {
                        active: false,
                        cellular_connected: false,
                        active_tunnels: 0,
                        bytes_tx: 0,
                        bytes_rx: 0,
                    };
                };
                if let Some(exit) = book.exit.as_ref()
                    && let Ok(mut w) = exit.caps.write()
                {
                    *w = caps;
                }
                if caps.contains(Capability::PhoneNet) {
                    (None, book.to_status())
                } else {
                    book.active = false;
                    book.streams.clear();
                    book.proxy_streams.clear();
                    book.exit_streams.clear();
                    let runtimes = book.take_runtimes();
                    (Some(runtimes), book.to_status())
                }
            };
            if let Some((proxy_opt, exit_opt)) = taken {
                Self::shutdown_runtimes(proxy_opt, exit_opt).await;
            }
            st
        })
    }

    fn teardown_peer_async(&self, peer_fp: CertFingerprint) -> BoxFuture<'_, PhoneNetStatus> {
        let peers = Arc::clone(&self.peers);
        Box::pin(async move {
            let taken = {
                let mut guard = peers.lock().unwrap_or_else(PoisonError::into_inner);
                guard.remove(&peer_fp).map(|mut b| b.take_runtimes())
            };
            if let Some((proxy_opt, exit_opt)) = taken {
                Self::shutdown_runtimes(proxy_opt, exit_opt).await;
            }
            PhoneNetStatus {
                active: false,
                cellular_connected: false,
                active_tunnels: 0,
                bytes_tx: 0,
                bytes_rx: 0,
            }
        })
    }
}

pub trait UsbAdbDriver: Send + Sync {
    fn pair_wireless(
        &self,
        spec: &WirelessDebugPairSpec,
        pairing_code: &str,
    ) -> Pin<Box<dyn Future<Output = Result<String, CoreError>> + Send + '_>>;

    fn connect_wireless(
        &self,
        host: &str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<String, CoreError>> + Send + '_>>;

    fn devices(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<AdbDeviceEntry>, CoreError>> + Send + '_>>;

    fn stage_apk_offer(
        &self,
        apk_path: &Path,
        package_name: &str,
        version_name: &str,
    ) -> Pin<Box<dyn Future<Output = Result<ApkPushOffer, CoreError>> + Send + '_>>;
}

#[derive(Debug, Clone, Default)]
pub struct DefaultUsbAdbDriver {
    client: AdbClient,
}

impl DefaultUsbAdbDriver {
    #[must_use]
    pub fn with_adb_binary(adb_bin: impl Into<String>) -> Self {
        Self {
            client: AdbClient::default().with_adb_bin(PathBuf::from(adb_bin.into())),
        }
    }

    #[must_use]
    pub fn with_client(client: AdbClient) -> Self {
        Self { client }
    }
}

impl UsbAdbDriver for DefaultUsbAdbDriver {
    fn pair_wireless(
        &self,
        spec: &WirelessDebugPairSpec,
        pairing_code: &str,
    ) -> Pin<Box<dyn Future<Output = Result<String, CoreError>> + Send + '_>> {
        let spec = spec.clone();
        let code = pairing_code.trim().to_string();
        let client = self.client.clone();
        Box::pin(async move {
            spec.validate()?;
            let pair_port = spec.pairing_port.unwrap_or(spec.port);
            let out = client
                .pair(spec.host.trim(), pair_port, &code)
                .await
                .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
            let trimmed = out.trim();
            Ok(if trimmed.is_empty() {
                format!("Paired with {}:{pair_port}", spec.host.trim())
            } else {
                trimmed.to_string()
            })
        })
    }

    fn connect_wireless(
        &self,
        host: &str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<String, CoreError>> + Send + '_>> {
        let host = host.trim().to_string();
        let client = self.client.clone();
        Box::pin(async move {
            let out = client
                .connect(&host, port)
                .await
                .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
            let trimmed = out.trim();
            if trimmed.to_ascii_lowercase().contains("cannot connect") {
                return Err(CoreError::Io(io::Error::other(format!(
                    "adb connect failed: {trimmed}"
                ))));
            }
            Ok(if trimmed.is_empty() {
                format!("Connected to {host}:{port}")
            } else {
                trimmed.to_string()
            })
        })
    }

    fn devices(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<AdbDeviceEntry>, CoreError>> + Send + '_>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .devices_l()
                .await
                .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))
        })
    }

    fn stage_apk_offer(
        &self,
        apk_path: &Path,
        package_name: &str,
        version_name: &str,
    ) -> Pin<Box<dyn Future<Output = Result<ApkPushOffer, CoreError>> + Send + '_>> {
        let path = apk_path.to_path_buf();
        let pkg = package_name.to_string();
        let ver = version_name.to_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let (_canonical, size, blake3_hash) =
                    verify_apk_blake3(&path, None).map_err(|e| {
                        CoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))
                    })?;
                let offer = ApkPushOffer {
                    package_name: pkg,
                    version_name: ver,
                    size,
                    blake3_hash,
                };
                offer.validate()?;
                Ok(offer)
            })
            .await
            .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?
        })
    }
}

// ---------------------------------------------------------------------------
// Call Media Auto-Pause / Resume Coordinator
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct CallMediaCoordinator {
    paused_by_peer: HashMap<CertFingerprint, (String, Vec<String>)>,
}

impl CallMediaCoordinator {
    pub async fn on_call_state(
        &mut self,
        peer_fp: CertFingerprint,
        event: &CallStateEvent,
        driver: &dyn CallMediaDriver,
    ) -> bool {
        match event.state {
            CallState::Ringing | CallState::Active => {
                if event.auto_pause_media
                    && !self.paused_by_peer.contains_key(&peer_fp)
                    && let Ok(players) = driver.list_players().await
                {
                    let mut paused = Vec::new();
                    for np in players {
                        if np.playing
                            && driver
                                .control_player(MprisControlCommand {
                                    player_id: np.player_id.clone(),
                                    action: MprisAction::Pause,
                                })
                                .await
                                .is_ok()
                        {
                            paused.push(np.player_id);
                        }
                    }
                    if !paused.is_empty() {
                        self.paused_by_peer
                            .insert(peer_fp, (event.call_id.clone(), paused));
                    }
                }
            }
            CallState::Ended | CallState::Idle => {
                self.resume_peer_if_paused(peer_fp, driver).await;
            }
        }
        self.is_auto_paused(peer_fp)
    }

    pub async fn resume_peer_if_paused(
        &mut self,
        peer_fp: CertFingerprint,
        driver: &dyn CallMediaDriver,
    ) {
        if let Some((_, player_ids)) = self.paused_by_peer.remove(&peer_fp) {
            for player_id in player_ids {
                let _ = driver
                    .control_player(MprisControlCommand {
                        player_id,
                        action: MprisAction::Play,
                    })
                    .await;
            }
        }
    }

    #[must_use]
    pub fn is_auto_paused(&self, peer_fp: CertFingerprint) -> bool {
        self.paused_by_peer
            .get(&peer_fp)
            .is_some_and(|(_, ids)| !ids.is_empty())
    }
}

// ---------------------------------------------------------------------------
// Per-Phone Session State & Engine Manager
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WirelessDebugWizardState {
    pub host: String,
    pub pairing_port: String,
    pub connect_port: String,
    pub pairing_code: String,
    pub paired: bool,
    pub connected: bool,
    pub status_message: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct PhoneSessionState {
    pub profile: Option<MobilePeerProfile>,
    pub sms_threads: Vec<SmsThreadSummary>,
    pub sms_messages: Vec<SmsMessageEntry>,
    pub pending_messaging_replies: Vec<MessagingAppReply>,
    pub call_logs: Vec<CallLogEntry>,
    pub active_call: Option<CallStateEvent>,
    pub bluetooth_hfp_active: bool,
    pub media_auto_paused: bool,
    pub photos: Vec<PhotoItemMeta>,
    pub photo_thumbnails: HashMap<String, Vec<u8>>,
    pub pending_photo_chunks: HashMap<String, Vec<PhotoThumbnailChunk>>,
    pub backup_synced_count: usize,
    pub backup_pending_count: usize,
    pub storage: Option<PhoneStorageSummary>,
    pub quiet_auto_mount: bool,
    pub screen_streaming: bool,
    pub pinch_zoom: PinchZoomState,
    pub apps: Vec<PhoneAppInfo>,
    pub launched_app_windows: HashSet<String>,
    pub staged_apk: Option<ApkPushOffer>,
    pub wireless_debug: WirelessDebugWizardState,
    pub phonenet_status: PhoneNetStatus,
    pub phonenet_proxy_addr: Option<SocketAddr>,
    pub usb_iso_layout: String,
}

impl Default for PhoneSessionState {
    fn default() -> Self {
        Self {
            profile: None,
            sms_threads: Vec::new(),
            sms_messages: Vec::new(),
            pending_messaging_replies: Vec::new(),
            call_logs: Vec::new(),
            active_call: None,
            bluetooth_hfp_active: false,
            media_auto_paused: false,
            photos: Vec::new(),
            photo_thumbnails: HashMap::new(),
            pending_photo_chunks: HashMap::new(),
            backup_synced_count: 0,
            backup_pending_count: 0,
            storage: None,
            quiet_auto_mount: false,
            screen_streaming: false,
            pinch_zoom: PinchZoomState::default(),
            apps: Vec::new(),
            launched_app_windows: HashSet::new(),
            staged_apk: None,
            wireless_debug: WirelessDebugWizardState::default(),
            phonenet_status: PhoneNetStatus {
                active: false,
                cellular_connected: false,
                active_tunnels: 0,
                bytes_tx: 0,
                bytes_rx: 0,
            },
            phonenet_proxy_addr: None,
            usb_iso_layout: "US".to_string(),
        }
    }
}

impl PhoneSessionState {
    #[must_use]
    pub fn is_standard_flavor(&self) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|p| p.flavor == MobileApkFlavor::Standard)
    }

    pub fn teardown_caps(&mut self, caps: CapabilitySet) {
        if !caps.contains(Capability::Telephony) {
            self.sms_threads.clear();
            self.sms_messages.clear();
            self.pending_messaging_replies.clear();
            self.call_logs.clear();
            self.active_call = None;
            self.media_auto_paused = false;
        }
        if !caps.contains(Capability::PhoneNet) {
            self.phonenet_status = PhoneNetStatus {
                active: false,
                cellular_connected: false,
                active_tunnels: 0,
                bytes_tx: 0,
                bytes_rx: 0,
            };
            self.phonenet_proxy_addr = None;
        }
        if !caps.contains(Capability::Files) {
            self.photos.clear();
            self.photo_thumbnails.clear();
            self.pending_photo_chunks.clear();
            self.storage = None;
            self.staged_apk = None;
            self.quiet_auto_mount = false;
            self.backup_pending_count = 0;
        }
        if !caps.contains(Capability::Screen) {
            self.apps.clear();
            self.launched_app_windows.clear();
            self.screen_streaming = false;
        }
        if !caps.contains(Capability::Kvm) {
            self.pinch_zoom.reset();
        }
    }
}

pub(crate) struct PhoneManager {
    pub(crate) sessions: HashMap<CertFingerprint, PhoneSessionState>,
    pub(crate) photo_backup: PhotoBackupEngine,
    pub(crate) call_media: CallMediaCoordinator,
}

impl PhoneManager {
    pub(crate) fn load_or_init(
        config_dir: &Path,
        configured_backup_dir: Option<&Path>,
    ) -> Result<Self, CoreError> {
        let mut photo_backup = PhotoBackupEngine::load_or_init(config_dir)?;
        if photo_backup.backup_root().is_none()
            && let Some(dir) = configured_backup_dir
        {
            let _ = photo_backup.set_backup_root(dir);
        }
        Ok(Self {
            sessions: HashMap::new(),
            photo_backup,
            call_media: CallMediaCoordinator::default(),
        })
    }

    pub(crate) fn session_mut(&mut self, peer_fp: CertFingerprint) -> &mut PhoneSessionState {
        self.sessions.entry(peer_fp).or_default()
    }

    pub(crate) fn apply_sms_threads(
        &mut self,
        peer_fp: CertFingerprint,
        threads: Vec<SmsThreadSummary>,
    ) {
        let st = self.session_mut(peer_fp);
        st.sms_threads = threads.into_iter().take(MAX_STORED_SMS_THREADS).collect();
    }

    pub(crate) fn apply_sms_messages(
        &mut self,
        peer_fp: CertFingerprint,
        messages: Vec<SmsMessageEntry>,
    ) {
        let st = self.session_mut(peer_fp);
        for msg in messages {
            st.sms_messages.retain(|m| m.message_id != msg.message_id);
            st.sms_messages.push(msg);
        }
        if st.sms_messages.len() > MAX_STORED_SMS_MESSAGES {
            let drain = st.sms_messages.len() - MAX_STORED_SMS_MESSAGES;
            st.sms_messages.drain(0..drain);
        }
    }

    pub(crate) fn apply_call_logs(&mut self, peer_fp: CertFingerprint, logs: Vec<CallLogEntry>) {
        let st = self.session_mut(peer_fp);
        st.call_logs = logs.into_iter().take(MAX_STORED_CALL_LOGS).collect();
    }

    pub(crate) fn apply_gallery_page(&mut self, peer_fp: CertFingerprint, page: &PhotoGalleryPage) {
        let st = self.session_mut(peer_fp);
        for item in &page.items {
            st.photos.retain(|p| p.id != item.id);
            st.photos.push(item.clone());
        }
        if st.photos.len() > MAX_STORED_PHOTOS {
            let drain = st.photos.len() - MAX_STORED_PHOTOS;
            st.photos.drain(0..drain);
        }
    }

    pub(crate) fn apply_thumbnail_chunk(
        &mut self,
        peer_fp: CertFingerprint,
        chunk: PhotoThumbnailChunk,
    ) -> Option<(String, Vec<u8>)> {
        if chunk.validate().is_err() {
            return None;
        }
        let st = self.session_mut(peer_fp);
        let photo_id = chunk.photo_id.clone();
        let total = usize::from(chunk.total_chunks);
        let expected_hash = chunk.blake3_hash;
        let bucket = st.pending_photo_chunks.entry(photo_id.clone()).or_default();
        if !bucket.iter().any(|c| c.chunk_index == chunk.chunk_index) {
            bucket.push(chunk);
        }
        if bucket.len() < total {
            return None;
        }
        let mut chunks = st.pending_photo_chunks.remove(&photo_id)?;
        chunks.sort_by_key(|c| c.chunk_index);
        let mut combined = Vec::new();
        for c in chunks {
            combined.extend_from_slice(&c.data);
        }
        if *blake3::hash(&combined).as_bytes() != expected_hash {
            return None;
        }
        if st.photo_thumbnails.len() >= MAX_STORED_THUMBNAILS
            && let Some(first_key) = st.photo_thumbnails.keys().next().cloned()
        {
            st.photo_thumbnails.remove(&first_key);
        }
        st.photo_thumbnails
            .insert(photo_id.clone(), combined.clone());
        Some((photo_id, combined))
    }

    pub(crate) fn apply_phone_apps(&mut self, peer_fp: CertFingerprint, apps: Vec<PhoneAppInfo>) {
        let st = self.session_mut(peer_fp);
        st.apps = apps.into_iter().take(MAX_PHONE_APPS).collect();
    }

    pub(crate) fn authorize_outbound(
        granted: CapabilitySet,
        env: &Envelope,
    ) -> Result<(), CoreError> {
        env.validate()?;
        if let Some(cap) = env.required_capability() {
            granted.require(cap).map_err(|_| {
                CoreError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("missing required {cap:?} capability for phone peer"),
                ))
            })?;
        }
        Ok(())
    }

    pub(crate) fn check_inbound(granted: CapabilitySet, env: &Envelope) -> Result<(), CoreError> {
        env.validate()?;
        if let Some(cap) = env.required_capability() {
            granted.require(cap).map_err(|_| {
                CoreError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("rejected phone envelope: peer lacks {cap:?} capability"),
                ))
            })?;
        }
        Ok(())
    }

    pub(crate) async fn on_caps_updated(
        &mut self,
        peer_fp: CertFingerprint,
        caps: CapabilitySet,
        phonenet: &dyn PhoneNetDriver,
        call_media: &dyn CallMediaDriver,
    ) {
        let _ = phonenet.sync_caps_async(peer_fp, caps).await;
        if !caps.contains(Capability::Telephony) {
            self.call_media
                .resume_peer_if_paused(peer_fp, call_media)
                .await;
        }
        if let Some(st) = self.sessions.get_mut(&peer_fp) {
            st.teardown_caps(caps);
        }
    }

    pub(crate) async fn on_disconnected(
        &mut self,
        peer_fp: CertFingerprint,
        phonenet: &dyn PhoneNetDriver,
        call_media: &dyn CallMediaDriver,
    ) {
        let _ = phonenet.teardown_peer_async(peer_fp).await;
        self.call_media
            .resume_peer_if_paused(peer_fp, call_media)
            .await;
        self.sessions.remove(&peer_fp);
    }

    pub(crate) fn encode_usb_key(
        scancode: u32,
        modifiers: u8,
        pressed: bool,
        iso_layout: &str,
    ) -> Result<UsbKeyboardHidEvent, CoreError> {
        UsbKeyboardPassthrough::encode_event(scancode, modifiers, pressed, iso_layout)
            .map_err(|e| CoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, e.to_string())))
    }

    pub(crate) fn sanitize_call_action(cmd: &CallActionCommand) -> Result<(), CoreError> {
        cmd.validate().map_err(CoreError::from)
    }

    pub(crate) fn sanitize_sms(cmd: &SendSmsCommand) -> Result<(), CoreError> {
        cmd.validate().map_err(CoreError::from)
    }

    pub(crate) fn sanitize_messaging_reply(reply: &MessagingAppReply) -> Result<(), CoreError> {
        reply.validate().map_err(CoreError::from)
    }

    pub(crate) fn sanitize_launch_app(cmd: &LaunchPhoneAppCommand) -> Result<(), CoreError> {
        cmd.validate().map_err(CoreError::from)
    }

    pub(crate) fn sanitize_usb_hid(ev: &UsbKeyboardHidEvent) -> Result<(), CoreError> {
        ev.validate()?;
        UsbKeyboardPassthrough::validate_iso_layout(&ev.iso_layout)
            .map_err(|e| CoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, e.to_string())))
    }
}
