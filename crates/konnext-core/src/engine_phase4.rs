//! Phase 4 runtime coordinator (`EnginePhase4`): 10-peer Mesh relay/dedup/manager ACL/WoL,
//! `Deck` presets/telemetry/OBS/CI, `ReZume` offer & TLS-WebDAV Live Edit lifecycle,
//! `Phone unlock` proximity EWMA + Ed25519 biometric verifier, `AirPlayReceiver` &
//! `SandboxedSmbServer` lifecycle, `KonnextdClient` authenticated IPC sync, and `IpaSigner`.

use std::collections::{HashMap, hash_map::Entry};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use konnext_net::airplay::{AirPlayReceiver, AirPlayReceiverConfig, AirPlayReceiverHandle};
use konnext_net::mount_servers::MountToken;
use konnext_net::smb_server::{SmbServer, SmbServerConfig, SmbServerHandle};
use konnext_net::usbmux::{UsbmuxClient, UsbmuxEndpoint, device_to_session_offer};
use konnext_net::wol_obs::{ObsWsClient, parse_mac_address, send_wol_magic_packet};
use konnext_platform::ipa_signer::{IpaAutoRefreshScheduler, evaluate_ipa_provision_status};
use konnext_platform::rezume_os::{WindowChooserEntry, probe_handoff_candidates};
use konnext_platform::shared_root::SharedRoot;
use konnext_proto::desktop_deep::OverviewQuickAction;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::Envelope;
use konnext_proto::phase4::{
    AirPlayReceiverStatus, BiometricUnlockResponse, DaemonMode, DeckActionInvoke, DeckTileKind,
    IpaProvisionStatus, IphoneUsbSessionOffer, MAX_BIOMETRIC_CHALLENGE_TTL_MS, MAX_MESH_PEERS,
    MeshClipboardRelay, MeshManagerApproval, MeshNotificationRelay, MeshOriginTag,
    ProximityLockSignal, ReZumeDecision, SmbShareOffer, WakeOnLanCommand,
    biometric_unlock_signing_bytes,
};
use konnext_proto::{Capability, CapabilitySet};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::clipboard::{
    ClipboardPrivacyHint, ClipboardTracker, PersistentClipboardStore, now_secs,
};
use crate::deck::{
    DeckManager, GithubActionsCiStatus, build_obs_request_from_deck_action,
    fetch_github_actions_status,
};
use crate::engine::{
    EngineCommand, EngineDrivers, EngineEvent, InternalEvent, PeerSession, now_millis,
};
use crate::error::CoreError;
use crate::mesh::{
    MeshCoordinator, MeshDedupFilter, MeshManagerAcl, MeshPeerState,
    mesh_manager_approval_signing_bytes,
};
use crate::notifications::{
    MirroredNotification, NotifDelivery, current_minute_of_day, evaluate_notification,
};
use crate::otp::extract_otp;
use crate::phone_unlock::{
    BiometricUnlockVerifier, PhoneUnlockError, ProximityLockConfig, ProximityLockTracker,
    ProximityState,
};
use crate::rezume::ReZumeCoordinator;
use crate::store::{AppConfig, CoreStore, PairedPeer};

const MAX_IPC_FRAME_BYTES: usize = 64 * 1024;
const IPC_IO_TIMEOUT: Duration = Duration::from_secs(5);
const IPC_MAC_CONTEXT: &str = "konnextd-ipc-auth-v1";
const IPA_PROVISION_SEVEN_DAYS_SECS: u64 = 7 * 86_400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum KonnextdWireCommand {
    QueryStatus,
    SetMode(DaemonMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum KonnextdDispatchOutcome {
    Executed,
    AuthorizedHostUnavailable,
    RejectedMode,
    RejectedUntrustedPeer,
    RejectedCapability,
    RejectedChallenge,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KonnextdWireRequest {
    command: KonnextdWireCommand,
    peer_fp: Option<CertFingerprint>,
    biometric_response: Option<BiometricUnlockResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KonnextdWireReply {
    ok: bool,
    authorized: bool,
    outcome: KonnextdDispatchOutcome,
    mode: DaemonMode,
    detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum KonnextdAuthWire {
    Challenge {
        server_nonce: [u8; 32],
    },
    Response {
        client_nonce: [u8; 32],
        client_mac: [u8; 32],
    },
    Ack {
        ok: bool,
        server_mac: [u8; 32],
    },
}

/// Snapshot produced by [`KonnextdClient`] after probing or syncing daemon state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonProbeStatus {
    pub mode: DaemonMode,
    pub socket_ready: bool,
    pub ipc_reachable: bool,
    pub detail: String,
}

/// Authenticated `blake3::keyed_hash` IPC client for the `konnextd` system daemon.
#[derive(Debug, Clone)]
pub struct KonnextdClient {
    socket_path: PathBuf,
    secret_path: PathBuf,
    mode: DaemonMode,
}

impl KonnextdClient {
    #[must_use]
    pub fn new(config_dir: &Path, mode: DaemonMode) -> Self {
        Self {
            socket_path: config_dir.join("konnextd.sock"),
            secret_path: config_dir.join("konnextd.secret"),
            mode,
        }
    }

    #[must_use]
    pub const fn mode(&self) -> DaemonMode {
        self.mode
    }

    pub async fn probe(&mut self) -> DaemonProbeStatus {
        self.roundtrip(KonnextdWireCommand::QueryStatus, self.mode)
            .await
    }

    pub async fn sync_mode(&mut self, mode: DaemonMode) -> DaemonProbeStatus {
        self.mode = mode;
        self.roundtrip(KonnextdWireCommand::SetMode(mode), mode)
            .await
    }

    async fn roundtrip(
        &mut self,
        command: KonnextdWireCommand,
        fallback_mode: DaemonMode,
    ) -> DaemonProbeStatus {
        let socket_ready = tokio::fs::try_exists(&self.socket_path)
            .await
            .unwrap_or(false);
        if !socket_ready {
            return DaemonProbeStatus {
                mode: fallback_mode,
                socket_ready: false,
                ipc_reachable: false,
                detail: format!(
                    "konnextd IPC socket not running at {}",
                    self.socket_path.display()
                ),
            };
        }
        let Ok(secret) = read_ipc_secret_if_owner_safe(&self.secret_path) else {
            return DaemonProbeStatus {
                mode: fallback_mode,
                socket_ready: true,
                ipc_reachable: false,
                detail: "konnextd IPC secret missing or failed permission verification".into(),
            };
        };

        let req = KonnextdWireRequest {
            command,
            peer_fp: None,
            biometric_response: None,
        };
        match send_authenticated_ipc_request(&self.socket_path, &secret, &req).await {
            Ok(reply) => {
                self.mode = reply.mode;
                DaemonProbeStatus {
                    mode: reply.mode,
                    socket_ready: true,
                    ipc_reachable: true,
                    detail: reply.detail,
                }
            }
            Err(err) => DaemonProbeStatus {
                mode: fallback_mode,
                socket_ready: true,
                ipc_reachable: false,
                detail: format!("konnextd IPC exchange failed: {err}"),
            },
        }
    }
}

fn read_ipc_secret_if_owner_safe(secret_path: &Path) -> io::Result<Zeroizing<String>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let meta = std::fs::symlink_metadata(secret_path)?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "konnextd secret is not a regular file",
            ));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "konnextd secret must have 0600 permissions",
            ));
        }
        if let Ok(proc_meta) = std::fs::metadata("/proc/self")
            && meta.uid() != proc_meta.uid()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "konnextd secret UID mismatch",
            ));
        }
    }
    let raw = Zeroizing::new(std::fs::read_to_string(secret_path)?);
    let trimmed = Zeroizing::new(raw.trim().to_string());
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "konnextd secret invalid",
        ));
    }
    Ok(trimmed)
}

async fn write_ipc_frame<S, T>(stream: &mut S, value: &T) -> io::Result<()>
where
    S: tokio::io::AsyncWrite + Unpin,
    T: Serialize,
{
    let payload = serde_json::to_vec(value).map_err(|e| io::Error::other(e.to_string()))?;
    if payload.len() > MAX_IPC_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC frame oversized",
        ));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "IPC frame length overflow"))?;
    tokio::time::timeout(IPC_IO_TIMEOUT, async {
        stream.write_all(&len.to_be_bytes()).await?;
        stream.write_all(&payload).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC write timeout"))?
}

async fn read_ipc_frame<S, T>(stream: &mut S) -> io::Result<T>
where
    S: tokio::io::AsyncRead + Unpin,
    T: serde::de::DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    tokio::time::timeout(IPC_IO_TIMEOUT, stream.read_exact(&mut len_buf))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC read timeout"))??;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_IPC_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid IPC frame size {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    tokio::time::timeout(IPC_IO_TIMEOUT, stream.read_exact(&mut buf))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC read timeout"))??;
    serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn compute_ipc_mac(key: &[u8; 32], prefix: &[u8], first: &[u8; 32], second: &[u8; 32]) -> [u8; 32] {
    let mut msg = Vec::with_capacity(prefix.len() + 64);
    msg.extend_from_slice(prefix);
    msg.extend_from_slice(first);
    msg.extend_from_slice(second);
    *blake3::keyed_hash(key, &msg).as_bytes()
}

async fn client_ipc_roundtrip<S>(
    stream: &mut S,
    secret: &Zeroizing<String>,
    req: &KonnextdWireRequest,
) -> io::Result<KonnextdWireReply>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mac_key = Zeroizing::new(blake3::derive_key(IPC_MAC_CONTEXT, secret.as_bytes()));
    let KonnextdAuthWire::Challenge { server_nonce } = read_ipc_frame(stream).await? else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected challenge",
        ));
    };
    let mut client_nonce = [0u8; 32];
    client_nonce[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    client_nonce[16..].copy_from_slice(Uuid::new_v4().as_bytes());

    let client_mac = compute_ipc_mac(
        &mac_key,
        b"konnextd-ipc-client-v1",
        &server_nonce,
        &client_nonce,
    );
    write_ipc_frame(
        stream,
        &KonnextdAuthWire::Response {
            client_nonce,
            client_mac,
        },
    )
    .await?;

    let KonnextdAuthWire::Ack { ok, server_mac } = read_ipc_frame(stream).await? else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected ack"));
    };
    if !ok {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "daemon rejected auth",
        ));
    }
    let expected = compute_ipc_mac(
        &mac_key,
        b"konnextd-ipc-server-v1",
        &client_nonce,
        &server_nonce,
    );
    if !bool::from(server_mac.ct_eq(&expected)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "server MAC mismatch",
        ));
    }
    write_ipc_frame(stream, req).await?;
    read_ipc_frame(stream).await
}

async fn send_authenticated_ipc_request(
    socket_path: &Path,
    secret: &Zeroizing<String>,
    req: &KonnextdWireRequest,
) -> io::Result<KonnextdWireReply> {
    #[cfg(unix)]
    {
        let mut stream = tokio::net::UnixStream::connect(socket_path).await?;
        client_ipc_roundtrip(&mut stream, secret, req).await
    }
    #[cfg(not(unix))]
    {
        let raw = std::fs::read_to_string(socket_path)?;
        let addr: SocketAddr = raw
            .trim()
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        client_ipc_roundtrip(&mut stream, secret, req).await
    }
}

/// Lifecycle handle wrapper for a sandboxed local SMB2 share server.
#[derive(Debug)]
pub struct SandboxedSmbServer {
    handle: SmbServerHandle,
    offer: SmbShareOffer,
    addr: SocketAddr,
}

impl SandboxedSmbServer {
    pub async fn start(config: SmbServerConfig) -> Result<Self, CoreError> {
        let handle = SmbServer::start(config)
            .await
            .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
        let offer = handle.offer();
        let addr = handle.local_addr();
        Ok(Self {
            handle,
            offer,
            addr,
        })
    }

    #[must_use]
    pub const fn offer(&self) -> &SmbShareOffer {
        &self.offer
    }

    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub async fn shutdown(self) -> Result<(), CoreError> {
        self.handle
            .shutdown()
            .await
            .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))
    }
}

/// Coordinates IPA provisioning state & 7-day auto-refresh scheduling inside [`EnginePhase4`].
#[derive(Debug, Clone)]
pub struct IpaSigner {
    scheduler: IpaAutoRefreshScheduler,
    status: IpaProvisionStatus,
}

impl IpaSigner {
    #[must_use]
    pub fn new(auto_refresh_enabled: bool, now_secs: u64) -> Self {
        let bundle_id = "org.konnext.Konnext.sideload";
        let app_name = "Konnext Mobile";
        let expires = now_secs.saturating_add(IPA_PROVISION_SEVEN_DAYS_SECS);
        let status = evaluate_ipa_provision_status(
            bundle_id,
            app_name,
            expires,
            auto_refresh_enabled,
            false,
            now_secs,
        )
        .unwrap_or(IpaProvisionStatus {
            bundle_id: bundle_id.to_string(),
            app_name: app_name.to_string(),
            expires_at_epoch_secs: expires,
            auto_refresh_enabled,
            signed_ready: false,
            status_message: "Not signed yet".to_string(),
        });
        Self {
            scheduler: IpaAutoRefreshScheduler::new(status.clone()),
            status,
        }
    }

    pub fn stage_signed(
        &mut self,
        bundle_id: &str,
        app_name: &str,
        auto_refresh_enabled: bool,
        now_secs: u64,
    ) -> Result<IpaProvisionStatus, CoreError> {
        let expires = now_secs.saturating_add(IPA_PROVISION_SEVEN_DAYS_SECS);
        let next = evaluate_ipa_provision_status(
            bundle_id,
            app_name,
            expires,
            auto_refresh_enabled,
            true,
            now_secs,
        )
        .map_err(|e| CoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, e.to_string())))?;
        self.scheduler = IpaAutoRefreshScheduler::new(next.clone());
        self.status = next.clone();
        Ok(next)
    }

    #[must_use]
    pub const fn status(&self) -> &IpaProvisionStatus {
        &self.status
    }
}

pub(crate) enum Phase4InternalEvent {
    DeckGithubCi {
        slug: String,
        result: Result<GithubActionsCiStatus, String>,
    },
    ReZumeCandidates {
        windows: Vec<WindowChooserEntry>,
    },
    IphoneUsbProbed {
        usbmux_ready: bool,
        devices: Vec<IphoneUsbSessionOffer>,
    },
}

pub(crate) struct Phase4Ctx<'a> {
    pub(crate) identity: &'a DeviceIdentity,
    pub(crate) store: &'a mut CoreStore,
    pub(crate) clipboard: &'a mut ClipboardTracker,
    pub(crate) persistent_clipboard: &'a mut PersistentClipboardStore,
    pub(crate) drivers: &'a EngineDrivers,
    pub(crate) sessions: &'a HashMap<CertFingerprint, PeerSession>,
    pub(crate) ev_tx: &'a mpsc::UnboundedSender<EngineEvent>,
    pub(crate) int_tx: &'a mpsc::UnboundedSender<InternalEvent>,
    pub(crate) host_dnd: bool,
}

/// Phase 4 state and lifecycle coordinator owned by [`KonnextEngine`](crate::engine::KonnextEngine).
pub struct EnginePhase4 {
    pub local_fp: CertFingerprint,
    pub mesh: MeshCoordinator,
    pub mesh_dedup: MeshDedupFilter,
    pub mesh_acl: MeshManagerAcl,
    pub deck: DeckManager,
    pub rezume: ReZumeCoordinator,
    pub proximity_trackers: HashMap<CertFingerprint, ProximityLockTracker>,
    pub proximity_config: ProximityLockConfig,
    pub biometric_verifier: BiometricUnlockVerifier,
    pub airplay: Option<AirPlayReceiverHandle>,
    airplay_drain: Option<JoinHandle<()>>,
    pub smb: Option<SandboxedSmbServer>,
    pub konnextd_client: KonnextdClient,
    pub ipa_signer: IpaSigner,
    pub wol_dest_ip: Option<IpAddr>,
    pub mesh_seq: u64,
    pub obs_client: Option<ObsWsClient>,
}

impl EnginePhase4 {
    #[must_use]
    pub fn new(
        local_fp: CertFingerprint,
        config: &AppConfig,
        config_dir: &Path,
        peers: &[PairedPeer],
    ) -> Self {
        let mut mesh = MeshCoordinator::new(local_fp, &config.device_name);
        for peer in peers.iter().take(MAX_MESH_PEERS) {
            let _ = mesh.upsert_peer(MeshPeerState {
                fingerprint: peer.fingerprint,
                device_name: peer.device_name.clone(),
                granted_caps: peer.granted_caps,
                sharing_screen: false,
                sharing_audio: false,
                sharing_camera: false,
            });
        }
        let proximity_config = ProximityLockConfig {
            enabled: config.proximity_lock_enabled,
            threshold_dbm: config.proximity_rssi_threshold_dbm.clamp(-127, 0),
            grace_secs: config.proximity_grace_secs.clamp(1, 300),
            ..ProximityLockConfig::default()
        };
        Self {
            local_fp,
            mesh,
            mesh_dedup: MeshDedupFilter::new(local_fp),
            mesh_acl: MeshManagerAcl::new(),
            deck: DeckManager::new(),
            rezume: ReZumeCoordinator::new(),
            proximity_trackers: HashMap::new(),
            proximity_config,
            biometric_verifier: BiometricUnlockVerifier::new(),
            airplay: None,
            airplay_drain: None,
            smb: None,
            konnextd_client: KonnextdClient::new(config_dir, config.daemon_mode),
            ipa_signer: IpaSigner::new(config.ipa_auto_refresh_enabled, now_secs()),
            wol_dest_ip: None,
            mesh_seq: 0,
            obs_client: None,
        }
    }

    pub fn sync_store_peers(&mut self, peers: &[PairedPeer]) {
        for peer in peers.iter().take(MAX_MESH_PEERS) {
            let existing = self.mesh.peer(&peer.fingerprint).cloned();
            let _ = self.mesh.upsert_peer(MeshPeerState {
                fingerprint: peer.fingerprint,
                device_name: peer.device_name.clone(),
                granted_caps: peer.granted_caps,
                sharing_screen: existing.as_ref().is_some_and(|p| p.sharing_screen),
                sharing_audio: existing.as_ref().is_some_and(|p| p.sharing_audio),
                sharing_camera: existing.is_some_and(|p| p.sharing_camera),
            });
        }
    }

    #[must_use]
    pub fn wol_dest_ip(&self) -> IpAddr {
        self.wol_dest_ip.unwrap_or(IpAddr::V4(Ipv4Addr::BROADCAST))
    }

    pub async fn shutdown_all(&mut self) {
        self.stop_airplay(None).await;
        self.stop_smb(None).await;
        let _ = self.rezume.shutdown_all().await;
        if let Some(obs) = self.obs_client.take() {
            let _ = obs.close().await;
        }
    }

    pub fn on_peer_disconnected(&mut self, peer_fp: CertFingerprint) {
        if let Some(tracker) = self.proximity_trackers.get_mut(&peer_fp) {
            tracker.reset_unlocked();
        }
    }

    pub fn on_peer_forgotten(&mut self, peer_fp: CertFingerprint) {
        self.mesh.remove_peer(&peer_fp);
        self.mesh_acl.revoke_manager(&peer_fp);
        self.proximity_trackers.remove(&peer_fp);
    }

    pub async fn on_caps_updated(
        &mut self,
        all_peers: &[PairedPeer],
        peer_fp: CertFingerprint,
        prev_caps: CapabilitySet,
        new_caps: CapabilitySet,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        self.sync_store_peers(all_peers);

        if prev_caps.contains(Capability::Files) && !new_caps.contains(Capability::Files) {
            let any_files = all_peers
                .iter()
                .any(|p| p.granted_caps.contains(Capability::Files));
            if !any_files {
                self.stop_smb(Some(ev_tx)).await;
                let _ = self.rezume.shutdown_all().await;
                let _ = ev_tx.send(EngineEvent::ReZumeLiveEditStopped { offer_id: None });
            }
        }

        let prev_media =
            prev_caps.contains(Capability::Screen) || prev_caps.contains(Capability::Audio);
        let new_media =
            new_caps.contains(Capability::Screen) || new_caps.contains(Capability::Audio);
        if prev_media && !new_media {
            let any_media = all_peers.iter().any(|p| {
                p.granted_caps.contains(Capability::Screen)
                    || p.granted_caps.contains(Capability::Audio)
            });
            if !any_media {
                self.stop_airplay(Some(ev_tx)).await;
            }
        }

        if prev_caps.contains(Capability::Unlock) && !new_caps.contains(Capability::Unlock) {
            self.proximity_trackers.remove(&peer_fp);
        }
    }

    pub(crate) fn handle_internal(&mut self, ctx: &mut Phase4Ctx<'_>, ev: Phase4InternalEvent) {
        match ev {
            Phase4InternalEvent::DeckGithubCi { slug, result } => {
                match result {
                    Ok(status) => {
                        self.deck.set_ci_status(status);
                    }
                    Err(err) => {
                        emit_err(ctx.ev_tx, format!("GitHub Actions check ({slug}): {err}"));
                    }
                }
                let snap = self.deck.telemetry_snapshot(now_secs());
                let _ = ctx
                    .ev_tx
                    .send(EngineEvent::DeckTelemetryUpdated { snapshot: snap });
            }
            Phase4InternalEvent::ReZumeCandidates { windows } => {
                self.rezume.set_window_chooser(windows.clone());
                let _ = ctx
                    .ev_tx
                    .send(EngineEvent::ReZumeCandidatesUpdated { windows });
            }
            Phase4InternalEvent::IphoneUsbProbed {
                usbmux_ready,
                devices,
            } => {
                let _ = ctx.ev_tx.send(EngineEvent::IphoneUsbDevicesUpdated {
                    usbmux_ready,
                    devices,
                });
            }
        }
    }

    pub(crate) async fn handle_command(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        cmd: EngineCommand,
    ) -> Option<EngineCommand> {
        match cmd {
            EngineCommand::SendMeshClipboardRelay { .. }
            | EngineCommand::SendMeshNotificationRelay { .. }
            | EngineCommand::UpdateMeshPeerStreams { .. }
            | EngineCommand::UpdateMeshPlacements { .. }
            | EngineCommand::SetMeshShareCell { .. }
            | EngineCommand::BroadcastMeshTopology
            | EngineCommand::ApproveMeshManager { .. }
            | EngineCommand::RevokeMeshManager { .. }
            | EngineCommand::SendMeshManagerApproval { .. }
            | EngineCommand::SetWolDestinationIp { .. }
            | EngineCommand::SendWakeOnLan { .. }
            | EngineCommand::SetAcrossDevicesNotifications { .. } => {
                self.handle_mesh_command(ctx, cmd).await;
                None
            }
            EngineCommand::SelectDeckPreset { .. }
            | EngineCommand::InvokeDeckAction { .. }
            | EngineCommand::CheckDeckGithubCi { .. }
            | EngineCommand::ToggleDeckObs { .. }
            | EngineCommand::DeckObsControl { .. } => {
                self.handle_deck_command(ctx, cmd).await;
                None
            }
            EngineCommand::SendReZumeOffer { .. }
            | EngineCommand::StartReZumeLiveEditHost { .. }
            | EngineCommand::StopReZumeLiveEditHost { .. }
            | EngineCommand::RespondReZumeOffer { .. }
            | EngineCommand::RefreshReZumeCandidates => {
                self.handle_rezume_command(ctx, cmd).await;
                None
            }
            EngineCommand::SetDaemonMode { .. }
            | EngineCommand::ProbeDaemonStatus
            | EngineCommand::ConfigureProximityLock { .. }
            | EngineCommand::RecordProximityRssi { .. }
            | EngineCommand::SendBiometricUnlockChallenge { .. }
            | EngineCommand::RespondBiometricUnlockChallenge { .. }
            | EngineCommand::StartAirPlayReceiver { .. }
            | EngineCommand::StopAirPlayReceiver
            | EngineCommand::SetAirPlayPin { .. }
            | EngineCommand::StartSmbShare { .. }
            | EngineCommand::StopSmbShare
            | EngineCommand::ProbeIphoneUsb
            | EngineCommand::SignIphoneIpa { .. } => {
                self.handle_daemon_media_iphone_command(ctx, cmd).await;
                None
            }
            other => Some(other),
        }
    }

    pub(crate) async fn dispatch_inbound(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        env: Envelope,
    ) -> Option<Envelope> {
        let granted = if let Some(peer) = ctx.store.peer(&peer_fp) {
            peer.granted_caps
        } else {
            if env.required_capability().is_some()
                || matches!(env, Envelope::MeshNotificationRelay(_))
            {
                emit_err(
                    ctx.ev_tx,
                    format!(
                        "rejected Phase 4 envelope from unknown peer {}",
                        peer_fp.device_id()
                    ),
                );
                return None;
            }
            return Some(env);
        };

        match env {
            Envelope::MeshClipboardRelay(_)
            | Envelope::MeshNotificationRelay(_)
            | Envelope::MeshTopologyUpdate(_)
            | Envelope::MeshManagerApproval(_)
            | Envelope::WakeOnLanCommand(_) => {
                self.dispatch_inbound_mesh(ctx, peer_fp, granted, env).await;
                None
            }
            Envelope::DeckActionInvoke(_)
            | Envelope::DeckTelemetrySnapshot(_)
            | Envelope::ReZumeOffer(_)
            | Envelope::ReZumeDecision(_) => {
                self.dispatch_inbound_deck_rezume(ctx, peer_fp, granted, env);
                None
            }
            Envelope::BiometricUnlockChallenge(_)
            | Envelope::BiometricUnlockResponse(_)
            | Envelope::ProximityLockSignal(_)
            | Envelope::SmbShareOffer(_)
            | Envelope::AirPlayReceiverStatus(_)
            | Envelope::IphoneUsbSessionOffer(_)
            | Envelope::IpaProvisionStatus(_) => {
                self.dispatch_inbound_unlock_media_iphone(ctx, peer_fp, granted, env);
                None
            }
            other => Some(other),
        }
    }

    async fn handle_mesh_command(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SendMeshClipboardRelay { .. }
            | EngineCommand::SendMeshNotificationRelay { .. } => {
                self.handle_mesh_relay_command(ctx, cmd).await;
            }
            EngineCommand::UpdateMeshPeerStreams {
                screen,
                audio,
                camera,
            } => {
                self.mesh.set_local_streams(screen, audio, camera);
            }
            EngineCommand::UpdateMeshPlacements { placements } => {
                if let Err(err) = self.mesh.set_placements(placements) {
                    emit_err(ctx.ev_tx, err);
                }
            }
            EngineCommand::SetMeshShareCell { cell } => {
                if let Err(err) = self.mesh.set_share_cell(cell) {
                    emit_err(ctx.ev_tx, err);
                }
            }
            EngineCommand::BroadcastMeshTopology => {
                let update = self.mesh.to_topology_update();
                if let Err(err) = update.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let env = Envelope::MeshTopologyUpdate(update);
                for sess in ctx.sessions.values() {
                    let _ = sess.send_control(&env).await;
                }
            }
            EngineCommand::ApproveMeshManager { .. }
            | EngineCommand::RevokeMeshManager { .. }
            | EngineCommand::SendMeshManagerApproval { .. } => {
                self.handle_mesh_manager_command(ctx, cmd).await;
            }
            EngineCommand::SetWolDestinationIp { ip } => {
                self.wol_dest_ip = ip;
            }
            EngineCommand::SendWakeOnLan { .. } => {
                self.handle_wol_command(ctx, cmd).await;
            }
            EngineCommand::SetAcrossDevicesNotifications { enabled } => {
                ctx.store.config.across_devices_notifications = enabled;
                let _ = ctx.store.save();
            }
            _ => {}
        }
    }

    async fn handle_mesh_relay_command(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SendMeshClipboardRelay { text } => {
                if text.is_empty() {
                    return;
                }
                self.mesh_seq = self.mesh_seq.saturating_add(1);
                let relay = MeshClipboardRelay {
                    origin: MeshOriginTag {
                        origin_fp: self.local_fp,
                        seq: self.mesh_seq,
                        hop_count: 0,
                    },
                    blake3_hash: *blake3::hash(text.as_bytes()).as_bytes(),
                    text,
                };
                if let Err(err) = relay.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                self.broadcast_to_capable_peers(
                    ctx,
                    None,
                    Capability::Clipboard,
                    &Envelope::MeshClipboardRelay(relay),
                )
                .await;
            }
            EngineCommand::SendMeshNotificationRelay {
                id,
                app_name,
                title,
                body,
            } => {
                self.mesh_seq = self.mesh_seq.saturating_add(1);
                let relay = MeshNotificationRelay {
                    origin: MeshOriginTag {
                        origin_fp: self.local_fp,
                        seq: self.mesh_seq,
                        hop_count: 0,
                    },
                    id,
                    origin_name: ctx.store.config.device_name.clone(),
                    app_name,
                    title,
                    body,
                    timestamp_ms: now_millis(),
                };
                if let Err(err) = relay.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                self.broadcast_to_capable_peers(
                    ctx,
                    None,
                    Capability::Clipboard,
                    &Envelope::MeshNotificationRelay(relay),
                )
                .await;
            }
            _ => {}
        }
    }

    async fn handle_mesh_manager_command(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::ApproveMeshManager { peer_fp, cert_der } => {
                let derived = cert_der.or_else(|| {
                    ctx.sessions
                        .get(&peer_fp)
                        .and_then(|s| s.peer_cert_der().map(ToOwned::to_owned))
                });
                let Some(der) = derived else {
                    emit_err(
                        ctx.ev_tx,
                        format!(
                            "cannot approve mesh manager {}: peer X.509 DER unavailable (connect peer first)",
                            peer_fp.device_id()
                        ),
                    );
                    return;
                };
                if let Err(err) = self.mesh_acl.approve_manager(&der) {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let _ = ctx.ev_tx.send(EngineEvent::MeshManagerAclUpdated {
                    approved_managers: self.mesh_acl.approved_managers(),
                });
            }
            EngineCommand::RevokeMeshManager { peer_fp } => {
                self.mesh_acl.revoke_manager(&peer_fp);
                let _ = ctx.ev_tx.send(EngineEvent::MeshManagerAclUpdated {
                    approved_managers: self.mesh_acl.approved_managers(),
                });
            }
            EngineCommand::SendMeshManagerApproval {
                to_peer,
                target_fp,
                approved_caps,
                approved,
            } => {
                let Some(sess) = ctx.sessions.get(&to_peer) else {
                    emit_err(
                        ctx.ev_tx,
                        format!("peer {} is not connected", to_peer.device_id()),
                    );
                    return;
                };
                let request_id = Uuid::new_v4();
                let timestamp_ms = now_millis();
                let bytes = mesh_manager_approval_signing_bytes(
                    request_id,
                    self.local_fp,
                    target_fp,
                    approved_caps,
                    approved,
                    timestamp_ms,
                );
                let signature = match ctx.identity.sign_message(&bytes) {
                    Ok(sig) => sig,
                    Err(err) => {
                        emit_err(ctx.ev_tx, err);
                        return;
                    }
                };
                let approval = MeshManagerApproval {
                    request_id,
                    manager_fp: self.local_fp,
                    target_fp,
                    approved_caps,
                    approved,
                    timestamp_ms,
                    signature,
                };
                if let Err(err) = sess
                    .send_control(&Envelope::MeshManagerApproval(approval))
                    .await
                {
                    emit_err(ctx.ev_tx, err);
                }
            }
            _ => {}
        }
    }

    async fn handle_wol_command(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        let EngineCommand::SendWakeOnLan {
            peer_fp,
            mac,
            target_name,
            port,
            destination,
        } = cmd
        else {
            return;
        };
        let target_mac = match parse_mac_address(&mac) {
            Ok(m) => m,
            Err(err) => {
                emit_err(ctx.ev_tx, err);
                return;
            }
        };
        let wol = WakeOnLanCommand {
            target_mac,
            target_name,
            port,
        };
        if let Err(err) = wol.validate() {
            emit_err(ctx.ev_tx, err);
            return;
        }
        if let Some(fp) = peer_fp {
            let Some(sess) = ctx.sessions.get(&fp) else {
                emit_err(ctx.ev_tx, format!("peer {} not connected", fp.device_id()));
                return;
            };
            if let Err(err) = sess.send_control(&Envelope::WakeOnLanCommand(wol)).await {
                emit_err(ctx.ev_tx, err);
            }
        } else {
            let dest = destination.unwrap_or_else(|| SocketAddr::new(self.wol_dest_ip(), wol.port));
            match send_wol_magic_packet(&wol, dest).await {
                Ok(bytes_sent) => {
                    let _ = ctx.ev_tx.send(EngineEvent::WakeOnLanDispatched {
                        from_peer: None,
                        target_name: wol.target_name,
                        bytes_sent,
                    });
                }
                Err(err) => emit_err(ctx.ev_tx, err),
            }
        }
    }

    async fn handle_deck_command(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SelectDeckPreset { preset } => {
                self.deck.select_preset(preset);
                self.emit_deck_telemetry(ctx.ev_tx);
            }
            EngineCommand::InvokeDeckAction { peer_fp, action } => {
                if let Err(err) = action.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                if let Some(fp) = peer_fp {
                    let Some(sess) = ctx.sessions.get(&fp) else {
                        emit_err(ctx.ev_tx, format!("peer {} not connected", fp.device_id()));
                        return;
                    };
                    if let Err(err) = sess.send_control(&Envelope::DeckActionInvoke(action)).await {
                        emit_err(ctx.ev_tx, err);
                    }
                } else {
                    self.apply_local_deck_action(action);
                    self.emit_deck_telemetry(ctx.ev_tx);
                }
            }
            EngineCommand::CheckDeckGithubCi { repo_slug } => {
                let int_tx = ctx.int_tx.clone();
                tokio::spawn(async move {
                    let res = fetch_github_actions_status(&repo_slug)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = int_tx.send(InternalEvent::Phase4(Phase4InternalEvent::DeckGithubCi {
                        slug: repo_slug,
                        result: res,
                    }));
                });
            }
            EngineCommand::ToggleDeckObs {
                addr,
                password,
                connect,
            } => {
                if !connect {
                    if let Some(obs) = self.obs_client.take() {
                        let _ = obs.close().await;
                    }
                    self.deck.set_obs_state(false, false, false, None);
                    self.emit_deck_telemetry(ctx.ev_tx);
                    return;
                }
                let Ok(parsed_addr) = addr.trim().parse::<SocketAddr>() else {
                    emit_err(ctx.ev_tx, "OBS WebSocket target must be host:port");
                    return;
                };
                match ObsWsClient::connect(parsed_addr, password.as_deref()).await {
                    Ok(mut client) => {
                        let streaming = client
                            .get_stream_status()
                            .await
                            .is_ok_and(|s| s.output_active);
                        self.obs_client = Some(client);
                        self.deck.set_obs_state(true, streaming, false, None);
                        self.emit_deck_telemetry(ctx.ev_tx);
                    }
                    Err(err) => emit_err(ctx.ev_tx, format!("OBS connect failed: {err}")),
                }
            }
            EngineCommand::DeckObsControl { scene_or_action } => {
                let Ok(req) = build_obs_request_from_deck_action(&scene_or_action) else {
                    emit_err(ctx.ev_tx, "invalid OBS action or scene");
                    return;
                };
                let Some(obs) = self.obs_client.as_mut() else {
                    emit_err(ctx.ev_tx, "OBS WebSocket is not connected");
                    return;
                };
                match obs.send_request(&req).await {
                    Ok(_) => self.emit_deck_telemetry(ctx.ev_tx),
                    Err(err) => emit_err(ctx.ev_tx, format!("OBS request failed: {err}")),
                }
            }
            _ => {}
        }
    }

    async fn handle_rezume_command(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SendReZumeOffer { peer_fp, offer } => {
                if let Err(err) = offer.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let Some(sess) = ctx.sessions.get(&peer_fp) else {
                    emit_err(
                        ctx.ev_tx,
                        format!("peer {} not connected", peer_fp.device_id()),
                    );
                    return;
                };
                if let Err(err) = sess.send_control(&Envelope::ReZumeOffer(offer)).await {
                    emit_err(ctx.ev_tx, err);
                }
            }
            EngineCommand::StartReZumeLiveEditHost {
                peer_fp,
                root_dir,
                doc_path,
                app_name,
                title,
            } => {
                self.handle_start_live_edit_host(
                    ctx, peer_fp, &root_dir, &doc_path, app_name, title,
                )
                .await;
            }
            EngineCommand::StopReZumeLiveEditHost { offer_id } => {
                let res = match offer_id {
                    Some(id) => self.rezume.stop_live_edit_host(id).await,
                    None => self.rezume.shutdown_all().await,
                };
                match res {
                    Ok(()) => {
                        let _ = ctx
                            .ev_tx
                            .send(EngineEvent::ReZumeLiveEditStopped { offer_id });
                    }
                    Err(err) => emit_err(ctx.ev_tx, err),
                }
            }
            EngineCommand::RespondReZumeOffer {
                peer_fp,
                offer_id,
                accepted,
                selected_window_id,
                reason,
            } => {
                self.handle_respond_rezume(
                    ctx,
                    peer_fp,
                    offer_id,
                    accepted,
                    selected_window_id,
                    reason,
                )
                .await;
            }
            EngineCommand::RefreshReZumeCandidates => {
                let int_tx = ctx.int_tx.clone();
                tokio::spawn(async move {
                    let windows = probe_handoff_candidates().await.windows;
                    let _ = int_tx.send(InternalEvent::Phase4(
                        Phase4InternalEvent::ReZumeCandidates { windows },
                    ));
                });
            }
            _ => {}
        }
    }

    async fn handle_start_live_edit_host(
        &mut self,
        ctx: &Phase4Ctx<'_>,
        peer_fp: Option<CertFingerprint>,
        root_dir: &Path,
        doc_path: &str,
        app_name: String,
        title: String,
    ) {
        match self
            .rezume
            .start_live_edit_host(
                root_dir,
                doc_path,
                app_name,
                title,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            )
            .await
        {
            Ok(offer) => {
                let _ = ctx.ev_tx.send(EngineEvent::ReZumeLiveEditStarted {
                    offer: offer.clone(),
                });
                if let Some(fp) = peer_fp {
                    if let Some(sess) = ctx.sessions.get(&fp) {
                        if let Err(err) = sess.send_control(&Envelope::ReZumeOffer(offer)).await {
                            emit_err(ctx.ev_tx, err);
                        }
                    } else {
                        emit_err(ctx.ev_tx, format!("peer {} not connected", fp.device_id()));
                    }
                }
            }
            Err(err) => emit_err(ctx.ev_tx, err),
        }
    }

    async fn handle_respond_rezume(
        &mut self,
        ctx: &Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        offer_id: Uuid,
        accepted: bool,
        selected_window_id: Option<u64>,
        reason: Option<String>,
    ) {
        let decision = match self.rezume.decide_preview_offer(
            offer_id,
            accepted,
            selected_window_id,
            reason.clone(),
        ) {
            Ok(outcome) => outcome.decision,
            Err(crate::rezume::ReZumeError::OfferNotFound(_)) => ReZumeDecision {
                offer_id,
                accepted,
                selected_window_id,
                reason,
            },
            Err(err) => {
                emit_err(ctx.ev_tx, err);
                return;
            }
        };
        if let Err(err) = decision.validate() {
            emit_err(ctx.ev_tx, err);
            return;
        }
        if let Some(sess) = ctx.sessions.get(&peer_fp) {
            if let Err(err) = sess.send_control(&Envelope::ReZumeDecision(decision)).await {
                emit_err(ctx.ev_tx, err);
            }
        } else {
            emit_err(
                ctx.ev_tx,
                format!("peer {} not connected", peer_fp.device_id()),
            );
        }
    }

    async fn handle_daemon_media_iphone_command(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        cmd: EngineCommand,
    ) {
        match cmd {
            EngineCommand::SetDaemonMode { .. }
            | EngineCommand::ProbeDaemonStatus
            | EngineCommand::ConfigureProximityLock { .. }
            | EngineCommand::RecordProximityRssi { .. } => {
                self.handle_daemon_proximity(ctx, cmd).await;
            }
            EngineCommand::SendBiometricUnlockChallenge { .. }
            | EngineCommand::RespondBiometricUnlockChallenge { .. } => {
                self.handle_biometric_command(ctx, cmd).await;
            }
            EngineCommand::StartAirPlayReceiver { .. }
            | EngineCommand::StopAirPlayReceiver
            | EngineCommand::SetAirPlayPin { .. }
            | EngineCommand::StartSmbShare { .. }
            | EngineCommand::StopSmbShare => self.handle_airplay_smb_command(ctx, cmd).await,
            EngineCommand::ProbeIphoneUsb | EngineCommand::SignIphoneIpa { .. } => {
                self.handle_iphone_command(ctx, cmd);
            }
            _ => {}
        }
    }

    async fn handle_daemon_proximity(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SetDaemonMode { mode } => {
                ctx.store.config.daemon_mode = mode;
                let _ = ctx.store.save();
                let st = self.konnextd_client.sync_mode(mode).await;
                let _ = ctx.ev_tx.send(EngineEvent::DaemonStatusUpdated {
                    mode: st.mode,
                    socket_ready: st.socket_ready,
                    ipc_reachable: st.ipc_reachable,
                    detail: st.detail,
                });
            }
            EngineCommand::ProbeDaemonStatus => {
                let st = self.konnextd_client.probe().await;
                let _ = ctx.ev_tx.send(EngineEvent::DaemonStatusUpdated {
                    mode: st.mode,
                    socket_ready: st.socket_ready,
                    ipc_reachable: st.ipc_reachable,
                    detail: st.detail,
                });
            }
            EngineCommand::ConfigureProximityLock { config } => {
                if let Err(err) = config.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                self.proximity_config = config;
                ctx.store.config.proximity_lock_enabled = config.enabled;
                ctx.store.config.proximity_rssi_threshold_dbm = config.threshold_dbm;
                ctx.store.config.proximity_grace_secs = config.grace_secs;
                let _ = ctx.store.save();
                for tracker in self.proximity_trackers.values_mut() {
                    let _ = tracker.set_config(config);
                }
            }
            EngineCommand::RecordProximityRssi { peer_fp, rssi_dbm } => {
                let tracker = match get_or_init_proximity_tracker(
                    &mut self.proximity_trackers,
                    peer_fp,
                    self.proximity_config,
                ) {
                    Ok(t) => t,
                    Err(err) => {
                        emit_err(ctx.ev_tx, err);
                        return;
                    }
                };
                match tracker.record_rssi(rssi_dbm, now_millis()) {
                    Ok(signal) => {
                        let locked = tracker.state() == ProximityState::Locked;
                        if locked && self.proximity_config.enabled {
                            let _ = ctx
                                .drivers
                                .host_control
                                .execute_overview_action(OverviewQuickAction::LockScreen);
                        }
                        let _ = ctx.ev_tx.send(EngineEvent::ProximityLockUpdated {
                            peer_fp,
                            signal,
                            locked,
                        });
                    }
                    Err(err) => emit_err(ctx.ev_tx, err),
                }
            }
            _ => {}
        }
    }

    async fn handle_biometric_command(&mut self, ctx: &Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SendBiometricUnlockChallenge {
                peer_fp,
                ttl_ms,
                reason,
            } => {
                let bounded_ttl = ttl_ms.clamp(1, MAX_BIOMETRIC_CHALLENGE_TTL_MS);
                let challenge = match self.biometric_verifier.issue_challenge(
                    self.local_fp,
                    peer_fp,
                    bounded_ttl,
                    reason,
                    now_millis(),
                ) {
                    Ok(ch) => ch,
                    Err(err) => {
                        emit_err(ctx.ev_tx, err);
                        return;
                    }
                };
                let Some(sess) = ctx.sessions.get(&peer_fp) else {
                    emit_err(
                        ctx.ev_tx,
                        format!("peer {} not connected", peer_fp.device_id()),
                    );
                    return;
                };
                if let Err(err) = sess
                    .send_control(&Envelope::BiometricUnlockChallenge(challenge.clone()))
                    .await
                {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let _ = ctx
                    .ev_tx
                    .send(EngineEvent::BiometricChallengeIssued { peer_fp, challenge });
            }
            EngineCommand::RespondBiometricUnlockChallenge {
                peer_fp,
                challenge,
                modality,
                approved,
            } => {
                let bytes = biometric_unlock_signing_bytes(
                    challenge.challenge_id,
                    challenge.requester_fp,
                    self.local_fp,
                    &challenge.nonce,
                    modality,
                    approved,
                );
                let signature = match ctx.identity.sign_message(&bytes) {
                    Ok(sig) => sig,
                    Err(err) => {
                        emit_err(ctx.ev_tx, err);
                        return;
                    }
                };
                let resp = BiometricUnlockResponse {
                    challenge_id: challenge.challenge_id,
                    signer_fp: self.local_fp,
                    modality,
                    approved,
                    nonce: challenge.nonce,
                    signer_cert_der: ctx.identity.cert_der().to_vec(),
                    signature,
                };
                let Some(sess) = ctx.sessions.get(&peer_fp) else {
                    emit_err(
                        ctx.ev_tx,
                        format!("peer {} not connected", peer_fp.device_id()),
                    );
                    return;
                };
                if let Err(err) = sess
                    .send_control(&Envelope::BiometricUnlockResponse(resp))
                    .await
                {
                    emit_err(ctx.ev_tx, err);
                }
            }
            _ => {}
        }
    }

    async fn handle_airplay_smb_command(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::StartAirPlayReceiver {
                receiver_name,
                pin,
                bind,
                airplay_port,
                raop_port,
                advertise_mdns,
            } => {
                self.stop_airplay(None).await;
                let bind_ip = bind.unwrap_or_else(default_private_bind_ip);
                let mut cfg = AirPlayReceiverConfig::new(receiver_name, bind_ip)
                    .with_ports(airplay_port, raop_port)
                    .with_mdns(advertise_mdns && !bind_ip.is_loopback())
                    .with_enabled(true);
                if let Some(p) = pin {
                    cfg = cfg.with_pin(p);
                }
                match AirPlayReceiver::start(cfg).await {
                    Ok((handle, mut rx)) => {
                        let status = handle.status();
                        self.airplay = Some(handle);
                        self.airplay_drain =
                            Some(tokio::spawn(
                                async move { while rx.recv().await.is_some() {} },
                            ));
                        ctx.store.config.airplay_receiver_enabled = true;
                        let _ = ctx.ev_tx.send(EngineEvent::AirPlayStatusUpdated { status });
                    }
                    Err(err) => emit_err(ctx.ev_tx, err),
                }
            }
            EngineCommand::StopAirPlayReceiver => {
                ctx.store.config.airplay_receiver_enabled = false;
                self.stop_airplay(Some(ctx.ev_tx)).await;
            }
            EngineCommand::SetAirPlayPin { pin } => {
                if let Some(p) = pin
                    && (p.len() != 4 || !p.bytes().all(|b| b.is_ascii_digit()))
                {
                    emit_err(ctx.ev_tx, "AirPlay pairing PIN must be exactly 4 digits");
                }
            }
            EngineCommand::StartSmbShare {
                share_root,
                share_name,
                username,
                password,
                read_only,
                bind,
                port,
                announce_to_peer,
            } => {
                self.start_smb_share(
                    ctx,
                    share_root,
                    share_name,
                    username,
                    password,
                    read_only,
                    bind,
                    port,
                    announce_to_peer,
                )
                .await;
            }
            EngineCommand::StopSmbShare => {
                ctx.store.config.smb_share_enabled = false;
                self.stop_smb(Some(ctx.ev_tx)).await;
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_smb_share(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        share_root: PathBuf,
        share_name: String,
        username: String,
        password: Option<String>,
        read_only: bool,
        bind: Option<IpAddr>,
        port: u16,
        announce_to_peer: Option<CertFingerprint>,
    ) {
        self.stop_smb(None).await;
        let root = match SharedRoot::open(&share_root, read_only) {
            Ok(r) => r,
            Err(err) => {
                emit_err(ctx.ev_tx, err);
                return;
            }
        };
        let token = match password {
            Some(pw) if !pw.is_empty() => match MountToken::from_secret(&pw) {
                Ok(t) => t,
                Err(err) => {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
            },
            _ => MountToken::generate(),
        };
        let bind_ip = bind.unwrap_or_else(default_private_bind_ip);
        let cfg = SmbServerConfig::new(root, share_name, username, token, bind_ip).with_port(port);
        match SandboxedSmbServer::start(cfg).await {
            Ok(server) => {
                let offer = server.offer().clone();
                let addr = server.local_addr();
                self.smb = Some(server);
                ctx.store.config.smb_share_enabled = true;
                let _ = ctx.ev_tx.send(EngineEvent::SmbShareStatusUpdated {
                    offer: Some(offer.clone()),
                    addr: Some(addr),
                });
                if let Some(fp) = announce_to_peer
                    && let Some(sess) = ctx.sessions.get(&fp)
                {
                    let _ = sess.send_control(&Envelope::SmbShareOffer(offer)).await;
                }
            }
            Err(err) => emit_err(ctx.ev_tx, err),
        }
    }

    fn handle_iphone_command(&mut self, ctx: &mut Phase4Ctx<'_>, cmd: EngineCommand) {
        match cmd {
            EngineCommand::ProbeIphoneUsb => {
                let int_tx = ctx.int_tx.clone();
                tokio::spawn(async move {
                    let ep = UsbmuxEndpoint::default();
                    let ready = match &ep {
                        #[cfg(unix)]
                        UsbmuxEndpoint::Unix(p) => tokio::fs::try_exists(p).await.unwrap_or(false),
                        UsbmuxEndpoint::Tcp(addr) => {
                            tokio::net::TcpStream::connect(addr).await.is_ok()
                        }
                    };
                    let devices = match UsbmuxClient::new(ep) {
                        Ok(client) if ready => client
                            .list_devices()
                            .await
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|d| device_to_session_offer(&d, 47910, true).ok())
                            .collect(),
                        _ => Vec::new(),
                    };
                    let _ = int_tx.send(InternalEvent::Phase4(
                        Phase4InternalEvent::IphoneUsbProbed {
                            usbmux_ready: ready,
                            devices,
                        },
                    ));
                });
            }
            EngineCommand::SignIphoneIpa {
                bundle_id,
                app_name,
                auto_refresh,
            } => {
                ctx.store.config.ipa_auto_refresh_enabled = auto_refresh;
                match self
                    .ipa_signer
                    .stage_signed(&bundle_id, &app_name, auto_refresh, now_secs())
                {
                    Ok(status) => {
                        let _ = ctx
                            .ev_tx
                            .send(EngineEvent::IpaProvisionStatusUpdated { status });
                    }
                    Err(err) => emit_err(ctx.ev_tx, err),
                }
            }
            _ => {}
        }
    }

    async fn dispatch_inbound_mesh(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
    ) {
        match env {
            Envelope::MeshClipboardRelay(_) | Envelope::MeshNotificationRelay(_) => {
                self.dispatch_inbound_mesh_relay(ctx, peer_fp, granted, env)
                    .await;
            }
            Envelope::MeshTopologyUpdate(_)
            | Envelope::MeshManagerApproval(_)
            | Envelope::WakeOnLanCommand(_) => {
                self.dispatch_inbound_mesh_control(ctx, peer_fp, granted, env)
                    .await;
            }
            _ => {}
        }
    }

    async fn dispatch_inbound_mesh_relay(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
    ) {
        match env {
            Envelope::MeshClipboardRelay(relay) => {
                if !require_cap(
                    granted,
                    Capability::Clipboard,
                    peer_fp,
                    ctx.ev_tx,
                    "MeshClipboardRelay",
                ) {
                    return;
                }
                let decision = match self.mesh_dedup.accept_clipboard_relay(&relay) {
                    Ok(d) => d,
                    Err(err) => {
                        emit_err(ctx.ev_tx, err);
                        return;
                    }
                };
                if decision.accepted {
                    if ctx
                        .clipboard
                        .accept_inbound_text(relay.blake3_hash, &relay.text)
                        && let Some(entry) = ctx.clipboard.history().front().cloned()
                    {
                        if ctx.store.config.persistent_clipboard_enabled {
                            let _ = ctx.persistent_clipboard.record_text(
                                &entry.text,
                                true,
                                ClipboardPrivacyHint::Normal,
                                now_secs(),
                            );
                        }
                        let _ = ctx.ev_tx.send(EngineEvent::ClipboardUpdated(entry));
                    }
                    let _ = ctx.ev_tx.send(EngineEvent::MeshClipboardRelayed {
                        from_peer: peer_fp,
                        relay: relay.clone(),
                    });
                }
                if let Some(fwd) = decision.forward {
                    self.broadcast_to_capable_peers(
                        ctx,
                        Some(peer_fp),
                        Capability::Clipboard,
                        &Envelope::MeshClipboardRelay(fwd),
                    )
                    .await;
                }
                self.emit_dedup_stats(ctx.ev_tx);
            }
            Envelope::MeshNotificationRelay(relay) => {
                if !require_cap(
                    granted,
                    Capability::Clipboard,
                    peer_fp,
                    ctx.ev_tx,
                    "MeshNotificationRelay",
                ) {
                    return;
                }
                let decision = match self.mesh_dedup.accept_notification_relay(&relay) {
                    Ok(d) => d,
                    Err(err) => {
                        emit_err(ctx.ev_tx, err);
                        return;
                    }
                };
                if decision.accepted {
                    Self::emit_relayed_notification(ctx, peer_fp, &relay);
                }
                if let Some(fwd) = decision.forward {
                    self.broadcast_to_capable_peers(
                        ctx,
                        Some(peer_fp),
                        Capability::Clipboard,
                        &Envelope::MeshNotificationRelay(fwd),
                    )
                    .await;
                }
                self.emit_dedup_stats(ctx.ev_tx);
            }
            _ => {}
        }
    }

    fn emit_relayed_notification(
        ctx: &Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        relay: &MeshNotificationRelay,
    ) {
        let delivery = evaluate_notification(
            &relay.app_name,
            &ctx.store.config.notif_rules,
            ctx.store.config.quiet_hours,
            current_minute_of_day(),
        );
        if delivery != NotifDelivery::DropHidden {
            let otp = extract_otp(&format!("{} {}", relay.title, relay.body));
            let _ = ctx
                .ev_tx
                .send(EngineEvent::NotificationReceived(MirroredNotification {
                    id: relay.id,
                    from_peer: peer_fp,
                    from_device: relay.origin_name.clone(),
                    app_name: relay.app_name.clone(),
                    title: relay.title.clone(),
                    body: relay.body.clone(),
                    otp,
                    timestamp_ms: relay.timestamp_ms,
                    quiet: ctx.host_dnd || delivery == NotifDelivery::QuietFeedOnly,
                    actions: Vec::new(),
                    supports_inline_reply: false,
                    progress: None,
                    last_reply: None,
                }));
        }
        let _ = ctx.ev_tx.send(EngineEvent::MeshNotificationRelayed {
            from_peer: peer_fp,
            relay: relay.clone(),
        });
    }

    async fn dispatch_inbound_mesh_control(
        &mut self,
        ctx: &Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
    ) {
        match env {
            Envelope::MeshTopologyUpdate(update) => {
                if !require_cap(
                    granted,
                    Capability::Screen,
                    peer_fp,
                    ctx.ev_tx,
                    "MeshTopologyUpdate",
                ) {
                    return;
                }
                if let Err(err) = self.mesh.apply_topology_update(&update) {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let _ = ctx.ev_tx.send(EngineEvent::MeshTopologyUpdated {
                    update,
                    peer_count: self.mesh.peer_count(),
                    placements: self.mesh.placements().to_vec(),
                    share_matrix: self.mesh.share_matrix(),
                });
            }
            Envelope::MeshManagerApproval(approval) => {
                if !require_cap(
                    granted,
                    Capability::Power,
                    peer_fp,
                    ctx.ev_tx,
                    "MeshManagerApproval",
                ) {
                    return;
                }
                if approval.manager_fp != peer_fp {
                    emit_err(
                        ctx.ev_tx,
                        format!(
                            "rejected MeshManagerApproval: sender {} does not match manager {}",
                            peer_fp.device_id(),
                            approval.manager_fp.device_id()
                        ),
                    );
                    return;
                }
                let Some(cert_der) = ctx.sessions.get(&peer_fp).and_then(|s| s.peer_cert_der())
                else {
                    emit_err(
                        ctx.ev_tx,
                        "rejected MeshManagerApproval: peer X.509 certificate DER unavailable",
                    );
                    return;
                };
                if let Err(err) = self.mesh_acl.verify_approval(&approval, cert_der) {
                    emit_err(ctx.ev_tx, format!("MeshManagerApproval rejected: {err}"));
                    return;
                }
                let _ = ctx.ev_tx.send(EngineEvent::MeshManagerApprovalReceived {
                    from_peer: peer_fp,
                    approval,
                });
            }
            Envelope::WakeOnLanCommand(cmd) => {
                if let Err(err) = self.mesh_acl.authorize_wol(&peer_fp, granted, &cmd) {
                    emit_err(
                        ctx.ev_tx,
                        format!("WakeOnLan rejected from {}: {err}", peer_fp.device_id()),
                    );
                    return;
                }
                let dest = SocketAddr::new(self.wol_dest_ip(), cmd.port);
                match send_wol_magic_packet(&cmd, dest).await {
                    Ok(bytes_sent) => {
                        let _ = ctx.ev_tx.send(EngineEvent::WakeOnLanDispatched {
                            from_peer: Some(peer_fp),
                            target_name: cmd.target_name,
                            bytes_sent,
                        });
                    }
                    Err(err) => emit_err(ctx.ev_tx, format!("WakeOnLan send failed: {err}")),
                }
            }
            _ => {}
        }
    }

    fn dispatch_inbound_deck_rezume(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
    ) {
        match env {
            Envelope::DeckActionInvoke(action) => {
                if !require_cap(
                    granted,
                    Capability::Kvm,
                    peer_fp,
                    ctx.ev_tx,
                    "DeckActionInvoke",
                ) {
                    return;
                }
                if let Err(err) = action.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                self.apply_local_deck_action(action.clone());
                let _ = ctx.ev_tx.send(EngineEvent::DeckActionReceived {
                    from_peer: peer_fp,
                    action,
                });
                self.emit_deck_telemetry(ctx.ev_tx);
            }
            Envelope::DeckTelemetrySnapshot(snapshot) => {
                if !require_cap(
                    granted,
                    Capability::Kvm,
                    peer_fp,
                    ctx.ev_tx,
                    "DeckTelemetrySnapshot",
                ) {
                    return;
                }
                if let Err(err) = snapshot.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let _ = ctx
                    .ev_tx
                    .send(EngineEvent::DeckTelemetryUpdated { snapshot });
            }
            Envelope::ReZumeOffer(offer) => {
                if !require_cap(
                    granted,
                    Capability::Files,
                    peer_fp,
                    ctx.ev_tx,
                    "ReZumeOffer",
                ) {
                    return;
                }
                match self
                    .rezume
                    .receive_preview_offer(peer_fp, offer.clone(), now_millis())
                {
                    Ok(entry) => {
                        let _ = ctx.ev_tx.send(EngineEvent::ReZumeOfferReceived {
                            from_peer: peer_fp,
                            offer,
                            https_warning: entry.https_recommended_warning,
                        });
                    }
                    Err(err) => emit_err(ctx.ev_tx, err),
                }
            }
            Envelope::ReZumeDecision(decision) => {
                if !require_cap(
                    granted,
                    Capability::Files,
                    peer_fp,
                    ctx.ev_tx,
                    "ReZumeDecision",
                ) {
                    return;
                }
                if let Err(err) = decision.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let _ = ctx.ev_tx.send(EngineEvent::ReZumeDecisionReceived {
                    from_peer: peer_fp,
                    decision,
                });
            }
            _ => {}
        }
    }

    fn dispatch_inbound_unlock_media_iphone(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
    ) {
        match env {
            Envelope::BiometricUnlockChallenge(_)
            | Envelope::BiometricUnlockResponse(_)
            | Envelope::ProximityLockSignal(_) => {
                self.dispatch_inbound_unlock(ctx, peer_fp, granted, env);
            }
            Envelope::SmbShareOffer(_)
            | Envelope::AirPlayReceiverStatus(_)
            | Envelope::IphoneUsbSessionOffer(_)
            | Envelope::IpaProvisionStatus(_) => {
                dispatch_inbound_media_iphone(ctx, peer_fp, granted, env);
            }
            _ => {}
        }
    }

    fn dispatch_inbound_unlock(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
    ) {
        match env {
            Envelope::BiometricUnlockChallenge(challenge) => {
                if !require_cap(
                    granted,
                    Capability::Unlock,
                    peer_fp,
                    ctx.ev_tx,
                    "BiometricUnlockChallenge",
                ) {
                    return;
                }
                if let Err(err) = challenge.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                if challenge.requester_fp != peer_fp {
                    emit_err(
                        ctx.ev_tx,
                        "rejected BiometricUnlockChallenge: requester_fp does not match peer",
                    );
                    return;
                }
                let _ = ctx.ev_tx.send(EngineEvent::BiometricChallengeReceived {
                    from_peer: peer_fp,
                    challenge,
                });
            }
            Envelope::BiometricUnlockResponse(resp) => {
                if !require_cap(
                    granted,
                    Capability::Unlock,
                    peer_fp,
                    ctx.ev_tx,
                    "BiometricUnlockResponse",
                ) {
                    return;
                }
                match self
                    .biometric_verifier
                    .verify_response(&resp, peer_fp, granted, now_millis())
                {
                    Ok(verified) => {
                        let _ = ctx.ev_tx.send(EngineEvent::BiometricUnlockVerified {
                            peer_fp: verified.signer_fp,
                            challenge_id: verified.challenge_id,
                            modality: verified.modality,
                        });
                    }
                    Err(err) => {
                        let reason = err.to_string();
                        let _ = ctx.ev_tx.send(EngineEvent::BiometricUnlockRejected {
                            peer_fp,
                            challenge_id: resp.challenge_id,
                            reason: reason.clone(),
                        });
                        emit_err(ctx.ev_tx, reason);
                    }
                }
            }
            Envelope::ProximityLockSignal(signal) => {
                self.dispatch_inbound_proximity_lock(ctx, peer_fp, granted, signal);
            }
            _ => {}
        }
    }

    fn dispatch_inbound_proximity_lock(
        &mut self,
        ctx: &mut Phase4Ctx<'_>,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        signal: ProximityLockSignal,
    ) {
        if !require_cap(
            granted,
            Capability::Unlock,
            peer_fp,
            ctx.ev_tx,
            "ProximityLockSignal",
        ) {
            return;
        }
        if let Err(err) = signal.validate() {
            emit_err(ctx.ev_tx, err);
            return;
        }
        let tracker = match get_or_init_proximity_tracker(
            &mut self.proximity_trackers,
            peer_fp,
            self.proximity_config,
        ) {
            Ok(t) => t,
            Err(err) => {
                emit_err(ctx.ev_tx, err);
                return;
            }
        };
        let updated = tracker
            .record_rssi(signal.rssi_dbm, now_millis())
            .unwrap_or(signal);
        let locked = tracker.state() == ProximityState::Locked
            || (self.proximity_config.enabled && signal.should_lock);
        if locked && self.proximity_config.enabled {
            let _ = ctx
                .drivers
                .host_control
                .execute_overview_action(OverviewQuickAction::LockScreen);
        }
        let _ = ctx.ev_tx.send(EngineEvent::ProximityLockUpdated {
            peer_fp,
            signal: updated,
            locked,
        });
    }

    async fn broadcast_to_capable_peers(
        &self,
        ctx: &Phase4Ctx<'_>,
        skip_peer: Option<CertFingerprint>,
        required_cap: Capability,
        env: &Envelope,
    ) {
        for (fp, sess) in ctx.sessions {
            if skip_peer.is_some_and(|skip| skip == *fp) {
                continue;
            }
            let allowed = ctx
                .store
                .peer(fp)
                .is_some_and(|p| p.granted_caps.contains(required_cap));
            if allowed {
                let _ = sess.send_control(env).await;
            }
        }
    }

    fn apply_local_deck_action(&mut self, action: DeckActionInvoke) {
        self.deck.select_preset(action.preset);
        match action.kind {
            DeckTileKind::BrightnessPercent { percent } => {
                let _ = self.deck.set_brightness(percent);
            }
            DeckTileKind::MixerVolume { app_id, percent } => {
                let _ = self.deck.set_mixer_channel(&app_id, percent);
            }
            _ => {
                let _ = self.deck.invoke_tile(action.tile_id);
            }
        }
    }

    fn emit_deck_telemetry(&self, ev_tx: &mpsc::UnboundedSender<EngineEvent>) {
        let snapshot = self.deck.telemetry_snapshot(now_secs());
        let _ = ev_tx.send(EngineEvent::DeckTelemetryUpdated { snapshot });
    }

    fn emit_dedup_stats(&self, ev_tx: &mpsc::UnboundedSender<EngineEvent>) {
        let _ = ev_tx.send(EngineEvent::MeshDedupStatsUpdated {
            accepted: self.mesh_dedup.accepted_count(),
            suppressed: self.mesh_dedup.suppressed_count(),
        });
    }

    async fn stop_airplay(&mut self, ev_tx: Option<&mpsc::UnboundedSender<EngineEvent>>) {
        if let Some(drain) = self.airplay_drain.take() {
            drain.abort();
        }
        if let Some(handle) = self.airplay.take() {
            let mut status = handle.status();
            let _ = handle.shutdown().await;
            status.active = false;
            status.mirroring_active = false;
            if let Some(tx) = ev_tx {
                let _ = tx.send(EngineEvent::AirPlayStatusUpdated { status });
            }
        } else if let Some(tx) = ev_tx {
            let _ = tx.send(EngineEvent::AirPlayStatusUpdated {
                status: AirPlayReceiverStatus {
                    active: false,
                    receiver_name: "Konnext AirPlay".to_string(),
                    raop_port: 5000,
                    airplay_port: 7000,
                    audio_enabled: true,
                    mirroring_active: false,
                    client_name: None,
                },
            });
        }
    }

    async fn stop_smb(&mut self, ev_tx: Option<&mpsc::UnboundedSender<EngineEvent>>) {
        if let Some(server) = self.smb.take() {
            let _ = server.shutdown().await;
            if let Some(tx) = ev_tx {
                let _ = tx.send(EngineEvent::SmbShareStatusUpdated {
                    offer: None,
                    addr: None,
                });
            }
        } else if let Some(tx) = ev_tx {
            let _ = tx.send(EngineEvent::SmbShareStatusUpdated {
                offer: None,
                addr: None,
            });
        }
    }
}

fn dispatch_inbound_media_iphone(
    ctx: &Phase4Ctx<'_>,
    peer_fp: CertFingerprint,
    granted: CapabilitySet,
    env: Envelope,
) {
    match env {
        Envelope::SmbShareOffer(offer) => {
            if require_cap(
                granted,
                Capability::Files,
                peer_fp,
                ctx.ev_tx,
                "SmbShareOffer",
            ) {
                if let Err(err) = offer.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let _ = ctx.ev_tx.send(EngineEvent::RemoteSmbShareOfferReceived {
                    from_peer: peer_fp,
                    offer,
                });
            }
        }
        Envelope::AirPlayReceiverStatus(status) => {
            if require_cap(
                granted,
                Capability::Screen,
                peer_fp,
                ctx.ev_tx,
                "AirPlayReceiverStatus",
            ) {
                if let Err(err) = status.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let _ = ctx.ev_tx.send(EngineEvent::RemoteAirPlayStatusReceived {
                    from_peer: peer_fp,
                    status,
                });
            }
        }
        Envelope::IphoneUsbSessionOffer(offer) => {
            if require_cap(
                granted,
                Capability::Screen,
                peer_fp,
                ctx.ev_tx,
                "IphoneUsbSessionOffer",
            ) {
                if let Err(err) = offer.validate() {
                    emit_err(ctx.ev_tx, err);
                    return;
                }
                let _ = ctx.ev_tx.send(EngineEvent::RemoteIphoneUsbOfferReceived {
                    from_peer: peer_fp,
                    offer,
                });
            }
        }
        Envelope::IpaProvisionStatus(status)
            if require_cap(
                granted,
                Capability::Files,
                peer_fp,
                ctx.ev_tx,
                "IpaProvisionStatus",
            ) =>
        {
            if let Err(err) = status.validate() {
                emit_err(ctx.ev_tx, err);
                return;
            }
            let _ = ctx
                .ev_tx
                .send(EngineEvent::IpaProvisionStatusUpdated { status });
        }
        _ => {}
    }
}

fn default_private_bind_ip() -> IpAddr {
    konnext_net::discovery::local_lan_ips()
        .into_iter()
        .find(|ip| ip.is_ipv4() && konnext_net::net_guard::is_private_or_tailscale_ip(*ip))
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

fn require_cap(
    granted: CapabilitySet,
    cap: Capability,
    peer_fp: CertFingerprint,
    ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    action: &str,
) -> bool {
    if let Err(err) = granted.require(cap) {
        emit_err(
            ev_tx,
            format!("rejected {action} from {}: {err}", peer_fp.device_id()),
        );
        return false;
    }
    true
}

fn get_or_init_proximity_tracker(
    trackers: &mut HashMap<CertFingerprint, ProximityLockTracker>,
    peer_fp: CertFingerprint,
    config: ProximityLockConfig,
) -> Result<&mut ProximityLockTracker, PhoneUnlockError> {
    match trackers.entry(peer_fp) {
        Entry::Occupied(e) => Ok(e.into_mut()),
        Entry::Vacant(e) => {
            let tracker = ProximityLockTracker::new(peer_fp, config)?;
            Ok(e.insert(tracker))
        }
    }
}

fn emit_err(ev_tx: &mpsc::UnboundedSender<EngineEvent>, err: impl std::fmt::Display) {
    let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn epoch_secs_helper_non_zero() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let signer = IpaSigner::new(true, now);
        assert!(signer.status().auto_refresh_enabled);
        assert!(!signer.status().signed_ready);
    }
}
