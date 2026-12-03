//! Drive sync over a real pinned QUIC session: manifests on the control stream,
//! file content over the existing atomic `.part` + BLAKE3 transfer in `konnext-net`.
//!
//! Dispatch rules: `Capability::Files` is enforced for every Drive request the peer
//! sends ([`authorize`]); `DriveFolders`/`DriveManifest` are only honoured from paired
//! peers for folders this device shares ([`filter_peer_folders`]); `MountOffer`s only
//! from paired peers for mounts this device asked for ([`MountRegistry`]).

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use konnext_net::files::{ReceiveSandbox, receive_file_from_connection, send_file_over_connection};
use konnext_net::quic::QuicPeerSession;
use konnext_proto::drive::{
    DriveConflictNotice, DriveFileRecord, DriveFolderMeta, DriveRequestFile, DriveSyncManifest,
    MountEndpointInfo, MountOffer,
};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::Envelope;
use konnext_proto::transport::PeerTransport;
use konnext_proto::{Capability, CapabilitySet};
use tokio::sync::mpsc;
use tokio::time::timeout;
use uuid::Uuid;

use crate::drive::{DriveError, DriveManager, SyncAction};
use crate::engine::now_millis;

/// `part` value of an empty, nil-folder `DriveManifest` meaning "I have finished my side".
pub const SYNC_DONE_PART: u32 = u32::MAX;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_RECORDS_PER_FOLDER: usize = 100_000;
const PARALLEL_STREAMS: usize = 4;
pub const MOUNT_OFFER_TTL: Duration = Duration::from_secs(120);

pub type SharedDrive = Arc<Mutex<DriveManager>>;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub downloaded: usize,
    pub trashed: usize,
    pub conflicts: usize,
    pub adopted: usize,
    pub resurrected: usize,
    pub served: usize,
    /// Actions skipped because the local file changed after the plan was made.
    pub skipped: Vec<String>,
}

/// Dispatch gate: Drive requests need `Capability::Files` among what this device
/// granted `granted_to_peer`, and the sender must be a paired peer.
pub fn authorize<S: BuildHasher>(
    envelope: &Envelope,
    paired_peers: &HashSet<CertFingerprint, S>,
    peer: &CertFingerprint,
    granted_to_peer: CapabilitySet,
) -> Result<(), DriveError> {
    if !paired_peers.contains(peer) {
        return Err(DriveError::Unsolicited("peer is not paired"));
    }
    if envelope.is_host_request()
        && let Some(cap) = envelope.required_capability()
    {
        granted_to_peer.require(cap)?;
    }
    Ok(())
}

/// Retain only folders advertised by a paired peer that this device also shares.
pub fn filter_peer_folders<S: BuildHasher>(
    mine: &[DriveFolderMeta],
    paired_peers: &HashSet<CertFingerprint, S>,
    peer: &CertFingerprint,
    theirs: Vec<DriveFolderMeta>,
) -> Result<Vec<DriveFolderMeta>, DriveError> {
    if !paired_peers.contains(peer) {
        return Err(DriveError::Unsolicited("peer is not paired"));
    }
    for meta in &theirs {
        meta.validate()?;
    }
    let shared_ids: HashSet<Uuid> = mine.iter().map(|m| m.folder_id).collect();
    Ok(theirs
        .into_iter()
        .filter(|t| shared_ids.contains(&t.folder_id))
        .collect())
}

/// Forward the peer's Drive/file control messages from a session into a sync inbox.
#[must_use]
pub fn spawn_inbox_pump(
    session: Arc<QuicPeerSession>,
) -> (mpsc::Receiver<Envelope>, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        while let Ok(envelope) = session.recv_control().await {
            if tx.send(envelope).await.is_err() {
                break;
            }
        }
    });
    (rx, task)
}

async fn with_drive<R: Send + 'static>(
    drive: &SharedDrive,
    work: impl FnOnce(&mut DriveManager) -> Result<R, DriveError> + Send + 'static,
) -> Result<R, DriveError> {
    let drive = Arc::clone(drive);
    tokio::task::spawn_blocking(move || {
        let mut guard = drive
            .lock()
            .map_err(|_| DriveError::Protocol("drive state lock poisoned".into()))?;
        work(&mut guard)
    })
    .await
    .map_err(|e| DriveError::Protocol(e.to_string()))?
}

async fn recv_authorized<S: BuildHasher>(
    inbox: &mut mpsc::Receiver<Envelope>,
    paired_peers: &HashSet<CertFingerprint, S>,
    peer: &CertFingerprint,
    granted: CapabilitySet,
) -> Result<Envelope, DriveError> {
    let envelope = timeout(IDLE_TIMEOUT, inbox.recv())
        .await
        .map_err(|_| DriveError::Timeout("peer message"))?
        .ok_or_else(|| DriveError::Protocol("peer control stream closed".into()))?;
    authorize(&envelope, paired_peers, peer, granted)?;
    Ok(envelope)
}

async fn send(session: &QuicPeerSession, envelope: Envelope) -> Result<(), DriveError> {
    session.send_control(&envelope).await?;
    Ok(())
}

/// Run one full two-way sync with a paired peer. Both devices call this concurrently
/// (each on its own end of the session); `inbox` carries the peer's control messages.
pub async fn sync_with_peer<S: BuildHasher>(
    drive: &SharedDrive,
    session: &QuicPeerSession,
    inbox: &mut mpsc::Receiver<Envelope>,
    paired_peers: &HashSet<CertFingerprint, S>,
    granted_to_peer: CapabilitySet,
) -> Result<SyncReport, DriveError> {
    let peer = session.info().peer_fingerprint;
    if !paired_peers.contains(&peer) {
        return Err(DriveError::Unsolicited("peer is not paired"));
    }
    granted_to_peer.require(Capability::Files)?;
    with_drive(drive, |m| m.rescan_all(now_millis()).map(|_| ())).await?;
    let manifests =
        exchange_manifests(drive, session, inbox, paired_peers, &peer, granted_to_peer).await?;
    let mut plans = Vec::with_capacity(manifests.len());
    for (folder_id, records) in manifests {
        let actions = with_drive(drive, move |m| Ok(m.folder(folder_id)?.plan(&records))).await?;
        plans.push((folder_id, actions));
    }
    let (refusal_tx, refusal_rx) = mpsc::unbounded_channel();
    let (mut report, served) = tokio::try_join!(
        request_side(drive, session, plans, refusal_rx),
        serve_side(
            drive,
            session,
            inbox,
            paired_peers,
            &peer,
            granted_to_peer,
            refusal_tx
        ),
    )?;
    report.served = served;
    with_drive(drive, |m| m.save()).await?;
    Ok(report)
}

async fn exchange_manifests<S: BuildHasher>(
    drive: &SharedDrive,
    session: &QuicPeerSession,
    inbox: &mut mpsc::Receiver<Envelope>,
    paired_peers: &HashSet<CertFingerprint, S>,
    peer: &CertFingerprint,
    granted: CapabilitySet,
) -> Result<HashMap<Uuid, Vec<DriveFileRecord>>, DriveError> {
    let mine = with_drive(drive, |m| Ok(m.metas())).await?;
    let ((), theirs) = tokio::try_join!(
        send(session, Envelope::DriveFolders(mine.clone())),
        recv_authorized(inbox, paired_peers, peer, granted),
    )?;
    let Envelope::DriveFolders(theirs) = theirs else {
        return Err(DriveError::Protocol("expected DriveFolders first".into()));
    };
    let common: HashSet<Uuid> = filter_peer_folders(&mine, paired_peers, peer, theirs)?
        .into_iter()
        .map(|m| m.folder_id)
        .collect();
    let ids = common.clone();
    let parts: Vec<DriveSyncManifest> = with_drive(drive, move |m| {
        let mut parts = Vec::new();
        for id in &ids {
            parts.extend(m.folder(*id)?.manifest_parts());
        }
        Ok(parts)
    })
    .await?;
    let send_all = async {
        for part in parts {
            send(session, Envelope::DriveManifest(part)).await?;
        }
        Ok::<(), DriveError>(())
    };
    let ((), received) = tokio::try_join!(
        send_all,
        receive_manifests(inbox, paired_peers, peer, granted, &common),
    )?;
    Ok(received)
}

async fn receive_manifests<S: BuildHasher>(
    inbox: &mut mpsc::Receiver<Envelope>,
    paired_peers: &HashSet<CertFingerprint, S>,
    peer: &CertFingerprint,
    granted: CapabilitySet,
    common: &HashSet<Uuid>,
) -> Result<HashMap<Uuid, Vec<DriveFileRecord>>, DriveError> {
    let mut pending = common.clone();
    let mut next_part: HashMap<Uuid, u32> = HashMap::new();
    let mut received: HashMap<Uuid, Vec<DriveFileRecord>> =
        common.iter().map(|id| (*id, Vec::new())).collect();
    while !pending.is_empty() {
        let Envelope::DriveManifest(part) =
            recv_authorized(inbox, paired_peers, peer, granted).await?
        else {
            return Err(DriveError::Protocol("expected DriveManifest".into()));
        };
        let Some(records) = received.get_mut(&part.folder_id) else {
            return Err(DriveError::Unsolicited(
                "manifest for a folder not shared here",
            ));
        };
        let expected = next_part.entry(part.folder_id).or_insert(0);
        if part.part != *expected || records.len() + part.records.len() > MAX_RECORDS_PER_FOLDER {
            return Err(DriveError::Protocol(
                "manifest part out of order or too large".into(),
            ));
        }
        *expected += 1;
        records.extend(part.records);
        if part.last {
            pending.remove(&part.folder_id);
        }
    }
    Ok(received)
}

async fn request_side(
    drive: &SharedDrive,
    session: &QuicPeerSession,
    plans: Vec<(Uuid, Vec<SyncAction>)>,
    mut refusals: mpsc::UnboundedReceiver<Uuid>,
) -> Result<SyncReport, DriveError> {
    let mut report = SyncReport::default();
    for (folder_id, actions) in plans {
        for action in actions {
            match apply_action(
                drive,
                session,
                folder_id,
                action,
                &mut refusals,
                &mut report,
            )
            .await
            {
                Ok(()) => {}
                Err(DriveError::LocallyModified(path) | DriveError::NotAvailable(path)) => {
                    report.skipped.push(path);
                }
                Err(other) => return Err(other),
            }
        }
    }
    send(
        session,
        Envelope::DriveManifest(DriveSyncManifest {
            folder_id: Uuid::nil(),
            part: SYNC_DONE_PART,
            last: true,
            records: Vec::new(),
        }),
    )
    .await?;
    Ok(report)
}

async fn apply_action(
    drive: &SharedDrive,
    session: &QuicPeerSession,
    folder_id: Uuid,
    action: SyncAction,
    refusals: &mut mpsc::UnboundedReceiver<Uuid>,
    report: &mut SyncReport,
) -> Result<(), DriveError> {
    match action {
        SyncAction::Download(remote) => {
            download(drive, session, folder_id, remote, refusals).await?;
            report.downloaded += 1;
        }
        SyncAction::ConflictThenDownload { remote, .. } => {
            let (notice, resolved_remote) = with_drive(drive, move |m| {
                m.folder_mut(folder_id)?.stash_conflict(&remote)
            })
            .await?;
            send(session, Envelope::DriveConflict(notice.clone())).await?;
            with_drive(drive, move |m| {
                m.record_conflict(notice);
                Ok(())
            })
            .await?;
            report.conflicts += 1;
            download(drive, session, folder_id, resolved_remote, refusals).await?;
            report.downloaded += 1;
        }
        SyncAction::TrashLocal(remote) => {
            with_drive(drive, move |m| {
                m.folder_mut(folder_id)?.trash_local(&remote)
            })
            .await?;
            report.trashed += 1;
        }
        SyncAction::AdoptVersion(remote) => {
            with_drive(drive, move |m| {
                m.folder_mut(folder_id)?.adopt(&remote);
                Ok(())
            })
            .await?;
            report.adopted += 1;
        }
        SyncAction::Resurrect(remote) => {
            with_drive(drive, move |m| {
                m.folder_mut(folder_id)?.resurrect(&remote);
                Ok(())
            })
            .await?;
            report.resurrected += 1;
        }
    }
    Ok(())
}

async fn download(
    drive: &SharedDrive,
    session: &QuicPeerSession,
    folder_id: Uuid,
    remote: DriveFileRecord,
    refusals: &mut mpsc::UnboundedReceiver<Uuid>,
) -> Result<(), DriveError> {
    let rel = remote.relative_path.clone();
    let guard_rel = rel.clone();
    let root = with_drive(drive, move |m| {
        let folder = m.folder(folder_id)?;
        folder.ensure_replaceable(&guard_rel)?;
        Ok(folder.path().to_path_buf())
    })
    .await?;
    let transfer_id = Uuid::new_v4();
    send(
        session,
        Envelope::DriveRequest(DriveRequestFile {
            folder_id,
            relative_path: rel.clone(),
            transfer_id,
        }),
    )
    .await?;
    let sandbox = ReceiveSandbox::new(&root)?;
    let receive = receive_file_from_connection(
        session.connection(),
        &sandbox,
        transfer_id,
        &rel,
        remote.size,
        remote.blake3_hash,
    );
    tokio::select! {
        res = timeout(TRANSFER_TIMEOUT, receive) => {
            res.map_err(|_| DriveError::Timeout("file transfer"))??;
        }
        refused = wait_refusal(refusals, transfer_id) => {
            refused?;
            return Err(DriveError::NotAvailable(rel));
        }
    }
    with_drive(drive, move |m| {
        m.folder_mut(folder_id)?.finish_download(&remote)
    })
    .await
}

async fn wait_refusal(
    refusals: &mut mpsc::UnboundedReceiver<Uuid>,
    transfer_id: Uuid,
) -> Result<(), DriveError> {
    loop {
        match refusals.recv().await {
            Some(id) if id == transfer_id => return Ok(()),
            Some(_) => {}
            None => std::future::pending::<()>().await,
        }
    }
}

async fn serve_side<S: BuildHasher>(
    drive: &SharedDrive,
    session: &QuicPeerSession,
    inbox: &mut mpsc::Receiver<Envelope>,
    paired_peers: &HashSet<CertFingerprint, S>,
    peer: &CertFingerprint,
    granted: CapabilitySet,
    refusals: mpsc::UnboundedSender<Uuid>,
) -> Result<usize, DriveError> {
    let mut served = 0;
    loop {
        match recv_authorized(inbox, paired_peers, peer, granted).await? {
            Envelope::DriveRequest(request) => {
                if serve_one(drive, session, &request).await? {
                    served += 1;
                }
            }
            Envelope::DriveConflict(notice) => record_peer_conflict(drive, notice).await?,
            Envelope::DriveManifest(done)
                if done.part == SYNC_DONE_PART && done.last && done.folder_id.is_nil() =>
            {
                return Ok(served);
            }
            Envelope::FileDecision {
                transfer_id,
                accepted: false,
            } => {
                let _ = refusals.send(transfer_id);
            }
            _ => {
                return Err(DriveError::Protocol(
                    "unexpected message during sync".into(),
                ));
            }
        }
    }
}

/// Serve a single authorized `DriveRequestFile` outside a full two-way sync session.
pub async fn serve_single_request(
    drive: &SharedDrive,
    session: &QuicPeerSession,
    request: &DriveRequestFile,
) -> Result<bool, DriveError> {
    serve_one(drive, session, request).await
}

/// Serve one file; a request that cannot be served is refused with `FileDecision`.
async fn serve_one(
    drive: &SharedDrive,
    session: &QuicPeerSession,
    request: &DriveRequestFile,
) -> Result<bool, DriveError> {
    let (folder_id, rel) = (request.folder_id, request.relative_path.clone());
    let found = with_drive(drive, move |m| m.folder(folder_id)?.file_for_request(&rel)).await;
    match found {
        Ok((path, _record)) => {
            timeout(
                TRANSFER_TIMEOUT,
                send_file_over_connection(
                    session.connection(),
                    request.transfer_id,
                    &path,
                    PARALLEL_STREAMS,
                ),
            )
            .await
            .map_err(|_| DriveError::Timeout("file send"))??;
            Ok(true)
        }
        Err(
            DriveError::NotAvailable(_) | DriveError::Sandbox(_) | DriveError::UnknownFolder(_),
        ) => {
            send(
                session,
                Envelope::FileDecision {
                    transfer_id: request.transfer_id,
                    accepted: false,
                },
            )
            .await?;
            Ok(false)
        }
        Err(other) => Err(other),
    }
}

async fn record_peer_conflict(
    drive: &SharedDrive,
    notice: DriveConflictNotice,
) -> Result<(), DriveError> {
    with_drive(drive, move |m| {
        if m.folder(notice.folder_id).is_err() {
            return Err(DriveError::Unsolicited(
                "conflict notice for a folder not shared here",
            ));
        }
        tracing::info!(
            event = "drive_conflict_peer_notice",
            folder_id = %notice.folder_id,
            relative_path = %notice.relative_path,
            conflict_copy_path = %notice.conflict_copy_path,
            remote_device = %notice.remote_device_name,
            "recorded peer conflict notice"
        );
        m.record_conflict(notice);
        m.save()
    })
    .await
}

/// Mounts this device asked a paired peer for; a `MountOffer` is only accepted from
/// the paired peer it was requested from, once, and before it expires.
#[derive(Debug, Default)]
pub struct MountRegistry {
    expected: HashMap<CertFingerprint, Instant>,
    active: HashMap<Uuid, (CertFingerprint, MountEndpointInfo)>,
}

impl MountRegistry {
    /// The user asked paired `peer` for a mount: arm exactly one acceptable offer.
    pub fn expect_offer_from<S: BuildHasher>(
        &mut self,
        paired_peers: &HashSet<CertFingerprint, S>,
        peer: CertFingerprint,
        now: Instant,
    ) -> Result<(), DriveError> {
        if !paired_peers.contains(&peer) {
            return Err(DriveError::Unsolicited("peer is not paired"));
        }
        self.expected.insert(peer, now + MOUNT_OFFER_TTL);
        tracing::info!(
            event = "mount_offer_requested",
            peer_id = %peer.device_id(),
            "armed expectation for requested peer mount offer"
        );
        Ok(())
    }

    pub fn accept_offer<S: BuildHasher>(
        &mut self,
        paired_peers: &HashSet<CertFingerprint, S>,
        peer: &CertFingerprint,
        offer: MountOffer,
        now: Instant,
    ) -> Result<MountEndpointInfo, DriveError> {
        if !paired_peers.contains(peer) {
            return Err(DriveError::Unsolicited("peer is not paired"));
        }
        offer.validate()?;
        match self.expected.remove(peer) {
            Some(deadline) if now <= deadline => {
                tracing::info!(
                    event = "mount_offer_accepted",
                    peer_id = %peer.device_id(),
                    offer_id = %offer.offer_id,
                    protocol = ?offer.endpoint.protocol,
                    port = offer.endpoint.port,
                    share_name = %offer.endpoint.share_name,
                    read_only = offer.endpoint.read_only,
                    "accepted requested mount offer"
                );
                self.active
                    .insert(offer.offer_id, (*peer, offer.endpoint.clone()));
                Ok(offer.endpoint)
            }
            Some(_) => Err(DriveError::Unsolicited("mount offer expired")),
            None => Err(DriveError::Unsolicited("mount offer was never requested")),
        }
    }

    /// Only the paired peer that made an offer may revoke it.
    pub fn revoke(
        &mut self,
        peer: &CertFingerprint,
        offer_id: Uuid,
    ) -> Result<MountEndpointInfo, DriveError> {
        match self.active.get(&offer_id) {
            Some((owner, _)) if owner == peer => {
                let (_, endpoint) = self
                    .active
                    .remove(&offer_id)
                    .ok_or(DriveError::Unsolicited("unknown mount offer"))?;
                tracing::info!(
                    event = "mount_offer_revoked",
                    peer_id = %peer.device_id(),
                    offer_id = %offer_id,
                    share_name = %endpoint.share_name,
                    "revoked active mount offer"
                );
                Ok(endpoint)
            }
            _ => Err(DriveError::Unsolicited("unknown mount offer")),
        }
    }

    #[must_use]
    pub fn active_offers(&self) -> usize {
        self.active.len()
    }
}
