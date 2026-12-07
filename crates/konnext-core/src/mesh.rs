use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use konnext_proto::error::ProtoError;
use konnext_proto::identity::{CertFingerprint, verify_cert_ed25519_signature};
use konnext_proto::message::ScreenEdge;
use konnext_proto::phase4::{
    MAX_CERT_DER_BYTES, MAX_MESH_HOPS, MAX_MESH_PEERS, MAX_MESH_PLACEMENTS, MAX_MESH_SHARE_CELLS,
    MeshClipboardRelay, MeshManagerApproval, MeshNotificationRelay, MeshOriginTag,
    MeshScreenPlacement, MeshShareCell, MeshTopologyUpdate, WakeOnLanCommand,
};
use konnext_proto::{AccessDenied, Capability, CapabilitySet};
use thiserror::Error;
use uuid::Uuid;

pub const DEFAULT_DEDUP_CAPACITY: usize = 4096;
pub const MAX_APPROVAL_REPLAY_CACHE: usize = 2048;
pub const MESH_MANAGER_APPROVAL_DOMAIN: &[u8] = b"konnext-phase4-mesh-manager-approval-v1\0";

#[derive(Debug, Error)]
pub enum MeshError {
    #[error("mesh peer limit reached (max {max})")]
    PeerLimitReached { max: usize },
    #[error("cannot add local device as a remote mesh peer")]
    SelfPeerRejected,
    #[error("unknown mesh peer: {0:?}")]
    PeerNotFound(CertFingerprint),
    #[error(
        "stale mesh topology revision from {origin:?}: incoming {incoming} <= current {current}"
    )]
    StaleTopologyRevision {
        origin: CertFingerprint,
        incoming: u64,
        current: u64,
    },
    #[error("invalid mesh screen placement: {0}")]
    InvalidPlacement(String),
    #[error("mesh hop_count {hop_count} exceeds maximum {max}")]
    HopLimitExceeded { hop_count: u8, max: u8 },
    #[error("mesh clipboard relay BLAKE3 digest mismatch")]
    HashMismatch,
    #[error("peer {0:?} is not an approved mesh manager")]
    UnapprovedManager(CertFingerprint),
    #[error("mesh manager certificate does not match manager fingerprint")]
    ManagerMismatch,
    #[error("duplicate mesh manager approval request id {0}")]
    ReplayDetected(Uuid),
    #[error(transparent)]
    AccessDenied(#[from] AccessDenied),
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshPeerState {
    pub fingerprint: CertFingerprint,
    pub device_name: String,
    pub granted_caps: CapabilitySet,
    pub sharing_screen: bool,
    pub sharing_audio: bool,
    pub sharing_camera: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshRelayDecision<T> {
    pub accepted: bool,
    pub forward: Option<T>,
}

#[derive(Debug, Clone)]
pub struct MeshCoordinator {
    local_fp: CertFingerprint,
    local_name: String,
    local_streams: (bool, bool, bool),
    revision: u64,
    peers: BTreeMap<[u8; 32], MeshPeerState>,
    placements: Vec<MeshScreenPlacement>,
    share_overrides: HashMap<(CertFingerprint, CertFingerprint), MeshShareCell>,
    remote_revisions: HashMap<CertFingerprint, u64>,
}

impl MeshCoordinator {
    #[must_use]
    pub fn new(local_fp: CertFingerprint, local_name: impl Into<String>) -> Self {
        Self {
            local_fp,
            local_name: local_name.into(),
            local_streams: (false, false, false),
            revision: 0,
            peers: BTreeMap::new(),
            placements: Vec::new(),
            share_overrides: HashMap::new(),
            remote_revisions: HashMap::new(),
        }
    }

    #[must_use]
    pub const fn local_fingerprint(&self) -> CertFingerprint {
        self.local_fp
    }

    #[must_use]
    pub fn local_name(&self) -> &str {
        &self.local_name
    }

    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    #[must_use]
    pub fn peers(&self) -> Vec<MeshPeerState> {
        self.peers.values().cloned().collect()
    }

    #[must_use]
    pub fn peer(&self, fp: &CertFingerprint) -> Option<&MeshPeerState> {
        self.peers.get(&fp.0)
    }

    pub fn upsert_peer(&mut self, peer: MeshPeerState) -> Result<(), MeshError> {
        if peer.fingerprint == self.local_fp {
            return Err(MeshError::SelfPeerRejected);
        }
        if !self.peers.contains_key(&peer.fingerprint.0) && self.peers.len() >= MAX_MESH_PEERS {
            return Err(MeshError::PeerLimitReached {
                max: MAX_MESH_PEERS,
            });
        }
        self.peers.insert(peer.fingerprint.0, peer);
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    pub fn remove_peer(&mut self, fp: &CertFingerprint) -> Option<MeshPeerState> {
        let removed = self.peers.remove(&fp.0)?;
        self.placements.retain(|p| p.peer_fp != *fp);
        self.share_overrides
            .retain(|(src, dst), _| src != fp && dst != fp);
        self.remote_revisions.remove(fp);
        self.revision = self.revision.saturating_add(1);
        Some(removed)
    }

    pub fn set_local_streams(&mut self, screen: bool, audio: bool, camera: bool) {
        self.local_streams = (screen, audio, camera);
        self.revision = self.revision.saturating_add(1);
    }

    pub fn set_peer_streams(
        &mut self,
        fp: CertFingerprint,
        screen: bool,
        audio: bool,
        camera: bool,
    ) -> Result<(), MeshError> {
        let entry = self
            .peers
            .get_mut(&fp.0)
            .ok_or(MeshError::PeerNotFound(fp))?;
        entry.sharing_screen = screen;
        entry.sharing_audio = audio;
        entry.sharing_camera = camera;
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    pub fn set_share_cell(&mut self, cell: MeshShareCell) -> Result<(), MeshError> {
        cell.validate()?;
        if !self.is_mesh_participant(&cell.source_fp) {
            return Err(MeshError::PeerNotFound(cell.source_fp));
        }
        if !self.is_mesh_participant(&cell.target_fp) {
            return Err(MeshError::PeerNotFound(cell.target_fp));
        }
        self.share_overrides
            .insert((cell.source_fp, cell.target_fp), cell);
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    #[must_use]
    pub fn share_matrix(&self) -> Vec<MeshShareCell> {
        let mut participants: Vec<(CertFingerprint, CapabilitySet, (bool, bool, bool))> =
            Vec::with_capacity(self.peers.len() + 1);
        participants.push((
            self.local_fp,
            CapabilitySet::default_desk(),
            self.local_streams,
        ));
        for peer in self.peers.values() {
            participants.push((
                peer.fingerprint,
                peer.granted_caps,
                (peer.sharing_screen, peer.sharing_audio, peer.sharing_camera),
            ));
        }

        let mut matrix =
            Vec::with_capacity(participants.len() * participants.len().saturating_sub(1));
        for (src_fp, src_caps, src_streams) in &participants {
            for (dst_fp, dst_caps, _) in &participants {
                if src_fp == dst_fp {
                    continue;
                }
                if let Some(explicit) = self.share_overrides.get(&(*src_fp, *dst_fp)) {
                    matrix.push(*explicit);
                } else {
                    let shared_caps = if *src_fp == self.local_fp {
                        *dst_caps
                    } else {
                        *src_caps
                    };
                    matrix.push(MeshShareCell {
                        source_fp: *src_fp,
                        target_fp: *dst_fp,
                        shared_caps,
                        sharing_screen: src_streams.0,
                        sharing_audio: src_streams.1,
                        sharing_camera: src_streams.2,
                    });
                }
            }
        }
        matrix
    }

    pub fn set_placements(
        &mut self,
        mut placements: Vec<MeshScreenPlacement>,
    ) -> Result<Vec<MeshScreenPlacement>, MeshError> {
        if placements.len() > MAX_MESH_PLACEMENTS {
            return Err(MeshError::InvalidPlacement(format!(
                "placement count {} exceeds maximum {MAX_MESH_PLACEMENTS}",
                placements.len()
            )));
        }
        for placement in &placements {
            placement.validate()?;
        }
        resolve_screen_map_layout(&mut placements);
        self.placements.clone_from(&placements);
        self.revision = self.revision.saturating_add(1);
        Ok(placements)
    }

    #[must_use]
    pub fn placements(&self) -> &[MeshScreenPlacement] {
        &self.placements
    }

    pub fn dock_screen(
        &mut self,
        peer_fp: CertFingerprint,
        monitor_id: u32,
        anchor_fp: CertFingerprint,
        edge: ScreenEdge,
    ) -> Result<Vec<MeshScreenPlacement>, MeshError> {
        if peer_fp == anchor_fp {
            return Err(MeshError::InvalidPlacement(
                "cannot dock a peer screen to itself".into(),
            ));
        }
        let Some(entry) = self
            .placements
            .iter_mut()
            .find(|p| p.peer_fp == peer_fp && p.monitor_id == monitor_id)
        else {
            return Err(MeshError::InvalidPlacement(format!(
                "screen {peer_fp:?}#{monitor_id} not found"
            )));
        };
        entry.docked_to_peer_fp = Some(anchor_fp);
        entry.docked_edge = Some(edge);
        resolve_screen_map_layout(&mut self.placements);
        self.revision = self.revision.saturating_add(1);
        Ok(self.placements.clone())
    }

    #[must_use]
    pub fn to_topology_update(&self) -> MeshTopologyUpdate {
        let peer_fps: Vec<CertFingerprint> = self
            .peers
            .values()
            .take(MAX_MESH_PEERS)
            .map(|p| p.fingerprint)
            .collect();
        let placements: Vec<MeshScreenPlacement> = self
            .placements
            .iter()
            .take(MAX_MESH_PLACEMENTS)
            .cloned()
            .collect();
        let share_matrix: Vec<MeshShareCell> = self
            .share_matrix()
            .into_iter()
            .take(MAX_MESH_SHARE_CELLS)
            .collect();
        MeshTopologyUpdate {
            origin_fp: self.local_fp,
            revision: self.revision,
            peer_fps,
            placements,
            share_matrix,
        }
    }

    pub fn apply_topology_update(&mut self, update: &MeshTopologyUpdate) -> Result<(), MeshError> {
        update.validate()?;
        if update.origin_fp == self.local_fp {
            return Err(MeshError::SelfPeerRejected);
        }
        let prev_rev = self
            .remote_revisions
            .get(&update.origin_fp)
            .copied()
            .unwrap_or(0);
        if update.revision <= prev_rev {
            return Err(MeshError::StaleTopologyRevision {
                origin: update.origin_fp,
                incoming: update.revision,
                current: prev_rev,
            });
        }

        // Ensure all new peers introduced by the update fit inside MAX_MESH_PEERS.
        let mut candidate_fps: HashSet<[u8; 32]> = self.peers.keys().copied().collect();
        if update.origin_fp != self.local_fp {
            candidate_fps.insert(update.origin_fp.0);
        }
        for fp in &update.peer_fps {
            if *fp != self.local_fp {
                candidate_fps.insert(fp.0);
            }
        }
        if candidate_fps.len() > MAX_MESH_PEERS {
            return Err(MeshError::PeerLimitReached {
                max: MAX_MESH_PEERS,
            });
        }

        self.ensure_peer_present(update.origin_fp);
        for &fp in &update.peer_fps {
            if fp != self.local_fp {
                self.ensure_peer_present(fp);
            }
        }

        for cell in &update.share_matrix {
            if self.is_mesh_participant(&cell.source_fp)
                && self.is_mesh_participant(&cell.target_fp)
            {
                self.share_overrides
                    .insert((cell.source_fp, cell.target_fp), *cell);
            }
        }

        for incoming in &update.placements {
            if let Some(existing) = self
                .placements
                .iter_mut()
                .find(|p| p.peer_fp == incoming.peer_fp && p.monitor_id == incoming.monitor_id)
            {
                *existing = incoming.clone();
            } else if self.placements.len() < MAX_MESH_PLACEMENTS {
                self.placements.push(incoming.clone());
            }
        }
        resolve_screen_map_layout(&mut self.placements);

        self.remote_revisions
            .insert(update.origin_fp, update.revision);
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    fn is_mesh_participant(&self, fp: &CertFingerprint) -> bool {
        *fp == self.local_fp || self.peers.contains_key(&fp.0)
    }

    fn ensure_peer_present(&mut self, fp: CertFingerprint) {
        self.peers.entry(fp.0).or_insert_with(|| MeshPeerState {
            fingerprint: fp,
            device_name: fp.device_id(),
            granted_caps: CapabilitySet::default_desk(),
            sharing_screen: false,
            sharing_audio: false,
            sharing_camera: false,
        });
    }
}

#[must_use]
pub fn rects_overlap(a: &MeshScreenPlacement, b: &MeshScreenPlacement) -> bool {
    let ax1 = i64::from(a.x);
    let ay1 = i64::from(a.y);
    let ax2 = ax1 + i64::from(a.width);
    let ay2 = ay1 + i64::from(a.height);

    let bx1 = i64::from(b.x);
    let by1 = i64::from(b.y);
    let bx2 = bx1 + i64::from(b.width);
    let by2 = by1 + i64::from(b.height);

    ax1 < bx2 && bx1 < ax2 && ay1 < by2 && by1 < ay2
}

/// Dock screens to their requested anchor edges (cycle-safe) and shift colliding
/// screens cleanly until no two placements intersect.
pub fn resolve_screen_map_layout(placements: &mut [MeshScreenPlacement]) {
    if placements.is_empty() {
        return;
    }

    // Step 1: resolve edge docking in topological order; break cycles deterministically.
    let mut docked_resolved = vec![false; placements.len()];
    for (idx, p) in placements.iter().enumerate() {
        if p.docked_to_peer_fp.is_none() || p.docked_edge.is_none() {
            docked_resolved[idx] = true;
        }
    }

    for _ in 0..placements.len() {
        let mut progressed = false;
        for idx in 0..placements.len() {
            if docked_resolved[idx] {
                continue;
            }
            let (Some(anchor_fp), Some(edge)) = (
                placements[idx].docked_to_peer_fp,
                placements[idx].docked_edge,
            ) else {
                docked_resolved[idx] = true;
                continue;
            };
            if anchor_fp == placements[idx].peer_fp {
                docked_resolved[idx] = true;
                continue;
            }
            let Some(anchor_idx) = placements
                .iter()
                .position(|candidate| candidate.peer_fp == anchor_fp)
            else {
                docked_resolved[idx] = true;
                continue;
            };
            if !docked_resolved[anchor_idx] {
                continue;
            }
            let (nx, ny) = compute_dock_coords(&placements[idx], &placements[anchor_idx], edge);
            placements[idx].x = nx;
            placements[idx].y = ny;
            docked_resolved[idx] = true;
            progressed = true;
        }
        if !progressed {
            break;
        }
    }

    // Step 2: place anchors first, then docked screens, and push past any overlaps.
    let mut order: Vec<usize> = (0..placements.len()).collect();
    order.sort_by_key(|&i| usize::from(placements[i].docked_to_peer_fp.is_some()));

    let mut placed: Vec<usize> = Vec::with_capacity(placements.len());
    for idx in order {
        let candidate = find_non_overlapping_coords(&placements[idx], &placed, placements);
        placements[idx].x = candidate.0;
        placements[idx].y = candidate.1;
        placed.push(idx);
    }
}

/// Snap `moving` to the closest edge of any screen in `anchors` within `snap_threshold_px`.
pub fn snap_to_nearest_edge(
    moving: &mut MeshScreenPlacement,
    anchors: &[MeshScreenPlacement],
    snap_threshold_px: i32,
) -> bool {
    let thresh = i64::from(snap_threshold_px.max(0));
    let mut best: Option<(i64, CertFingerprint, ScreenEdge, i32, i32)> = None;

    for anchor in anchors {
        if anchor.peer_fp == moving.peer_fp && anchor.monitor_id == moving.monitor_id {
            continue;
        }
        for edge in [
            ScreenEdge::Left,
            ScreenEdge::Right,
            ScreenEdge::Top,
            ScreenEdge::Bottom,
        ] {
            let (sx, sy) = compute_dock_coords(moving, anchor, edge);
            let dist = (i64::from(moving.x) - i64::from(sx)).abs()
                + (i64::from(moving.y) - i64::from(sy)).abs();
            let edge_gap = edge_gap_distance(moving, anchor, edge);
            if edge_gap <= thresh
                && best
                    .as_ref()
                    .is_none_or(|(best_dist, ..)| dist < *best_dist)
            {
                best = Some((dist, anchor.peer_fp, edge, sx, sy));
            }
        }
    }

    if let Some((_, anchor_fp, edge, sx, sy)) = best {
        moving.x = sx;
        moving.y = sy;
        moving.docked_to_peer_fp = Some(anchor_fp);
        moving.docked_edge = Some(edge);
        true
    } else {
        false
    }
}

fn edge_gap_distance(
    moving: &MeshScreenPlacement,
    anchor: &MeshScreenPlacement,
    edge: ScreenEdge,
) -> i64 {
    let mx1 = i64::from(moving.x);
    let my1 = i64::from(moving.y);
    let mx2 = mx1 + i64::from(moving.width);
    let my2 = my1 + i64::from(moving.height);

    let ax1 = i64::from(anchor.x);
    let ay1 = i64::from(anchor.y);
    let ax2 = ax1 + i64::from(anchor.width);
    let ay2 = ay1 + i64::from(anchor.height);

    match edge {
        ScreenEdge::Right => (mx1 - ax2).abs(),
        ScreenEdge::Left => (mx2 - ax1).abs(),
        ScreenEdge::Bottom => (my1 - ay2).abs(),
        ScreenEdge::Top => (my2 - ay1).abs(),
    }
}

fn compute_dock_coords(
    moving: &MeshScreenPlacement,
    anchor: &MeshScreenPlacement,
    edge: ScreenEdge,
) -> (i32, i32) {
    let ax = i64::from(anchor.x);
    let ay = i64::from(anchor.y);
    let aw = i64::from(anchor.width);
    let ah = i64::from(anchor.height);
    let mw = i64::from(moving.width);
    let mh = i64::from(moving.height);

    let (nx, ny) = match edge {
        ScreenEdge::Right => (ax + aw, ay),
        ScreenEdge::Left => (ax - mw, ay),
        ScreenEdge::Bottom => (ax, ay + ah),
        ScreenEdge::Top => (ax, ay - mh),
    };
    (clamp_i32(nx), clamp_i32(ny))
}

#[derive(Clone, Copy)]
enum PushDir {
    PosX,
    NegX,
    PosY,
    NegY,
}

fn find_non_overlapping_coords(
    target: &MeshScreenPlacement,
    placed: &[usize],
    all: &[MeshScreenPlacement],
) -> (i32, i32) {
    if !overlaps_any(target, placed, all) {
        return (target.x, target.y);
    }

    let (preferred, fallback): (&[PushDir], &[PushDir]) = match target.docked_edge {
        Some(ScreenEdge::Right) => (
            &[PushDir::PosY, PushDir::NegY, PushDir::PosX],
            &[PushDir::NegX],
        ),
        Some(ScreenEdge::Left) => (
            &[PushDir::PosY, PushDir::NegY, PushDir::NegX],
            &[PushDir::PosX],
        ),
        Some(ScreenEdge::Bottom) => (
            &[PushDir::PosX, PushDir::NegX, PushDir::PosY],
            &[PushDir::NegY],
        ),
        Some(ScreenEdge::Top) => (
            &[PushDir::PosX, PushDir::NegX, PushDir::NegY],
            &[PushDir::PosY],
        ),
        None => (
            &[PushDir::PosX, PushDir::NegX, PushDir::PosY, PushDir::NegY],
            &[],
        ),
    };

    if let Some((x, y)) = best_push_candidate(target, placed, all, preferred) {
        return (x, y);
    }
    best_push_candidate(target, placed, all, fallback).unwrap_or((target.x, target.y))
}

fn best_push_candidate(
    target: &MeshScreenPlacement,
    placed: &[usize],
    all: &[MeshScreenPlacement],
    dirs: &[PushDir],
) -> Option<(i32, i32)> {
    let orig_x = i64::from(target.x);
    let orig_y = i64::from(target.y);
    let mut best: Option<(i64, i32, i32)> = None;

    for &dir in dirs {
        if let Some((px, py)) = try_push_dir(target, placed, all, dir) {
            let dist = (i64::from(px) - orig_x).abs() + (i64::from(py) - orig_y).abs();
            if best.is_none_or(|(best_dist, ..)| dist < best_dist) {
                best = Some((dist, px, py));
            }
        }
    }

    best.map(|(_, x, y)| (x, y))
}

fn try_push_dir(
    target: &MeshScreenPlacement,
    placed: &[usize],
    all: &[MeshScreenPlacement],
    dir: PushDir,
) -> Option<(i32, i32)> {
    let mut probe = target.clone();
    let max_steps = placed.len().saturating_add(1);
    for _ in 0..max_steps {
        let Some(blocker) = first_overlap(&probe, placed, all) else {
            return Some((probe.x, probe.y));
        };
        let bx1 = i64::from(blocker.x);
        let by1 = i64::from(blocker.y);
        let bx2 = bx1 + i64::from(blocker.width);
        let by2 = by1 + i64::from(blocker.height);
        let pw = i64::from(probe.width);
        let ph = i64::from(probe.height);
        let (next_x, next_y) = match dir {
            PushDir::PosX => (clamp_i32(bx2), probe.y),
            PushDir::NegX => (clamp_i32(bx1 - pw), probe.y),
            PushDir::PosY => (probe.x, clamp_i32(by2)),
            PushDir::NegY => (probe.x, clamp_i32(by1 - ph)),
        };
        if (next_x, next_y) == (probe.x, probe.y) {
            return None;
        }
        probe.x = next_x;
        probe.y = next_y;
    }
    (!overlaps_any(&probe, placed, all)).then_some((probe.x, probe.y))
}

fn first_overlap<'a>(
    probe: &MeshScreenPlacement,
    placed: &[usize],
    all: &'a [MeshScreenPlacement],
) -> Option<&'a MeshScreenPlacement> {
    placed
        .iter()
        .map(|&idx| &all[idx])
        .find(|other| rects_overlap(probe, other))
}

fn overlaps_any(
    probe: &MeshScreenPlacement,
    placed: &[usize],
    all: &[MeshScreenPlacement],
) -> bool {
    first_overlap(probe, placed, all).is_some()
}

fn clamp_i32(val: i64) -> i32 {
    i32::try_from(val.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct MeshDedupFilter {
    local_fp: CertFingerprint,
    capacity: usize,
    ring: VecDeque<(CertFingerprint, u64)>,
    seen: HashSet<(CertFingerprint, u64)>,
    accepted_count: u64,
    suppressed_count: u64,
}

impl MeshDedupFilter {
    #[must_use]
    pub fn new(local_fp: CertFingerprint) -> Self {
        Self::with_capacity(local_fp, DEFAULT_DEDUP_CAPACITY)
    }

    #[must_use]
    pub fn with_capacity(local_fp: CertFingerprint, capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            local_fp,
            capacity: cap,
            ring: VecDeque::with_capacity(cap),
            seen: HashSet::with_capacity(cap),
            accepted_count: 0,
            suppressed_count: 0,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.ring.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    #[must_use]
    pub const fn accepted_count(&self) -> u64 {
        self.accepted_count
    }

    #[must_use]
    pub const fn suppressed_count(&self) -> u64 {
        self.suppressed_count
    }

    pub fn check_origin(&mut self, origin: MeshOriginTag) -> Result<bool, MeshError> {
        if origin.hop_count > MAX_MESH_HOPS {
            return Err(MeshError::HopLimitExceeded {
                hop_count: origin.hop_count,
                max: MAX_MESH_HOPS,
            });
        }
        if origin.origin_fp == self.local_fp {
            self.suppressed_count = self.suppressed_count.saturating_add(1);
            return Ok(false);
        }
        let key = (origin.origin_fp, origin.seq);
        if self.seen.contains(&key) {
            self.suppressed_count = self.suppressed_count.saturating_add(1);
            return Ok(false);
        }
        if self.ring.len() >= self.capacity
            && let Some(evicted) = self.ring.pop_front()
        {
            self.seen.remove(&evicted);
        }
        self.seen.insert(key);
        self.ring.push_back(key);
        self.accepted_count = self.accepted_count.saturating_add(1);
        Ok(true)
    }

    pub fn accept_clipboard_relay(
        &mut self,
        relay: &MeshClipboardRelay,
    ) -> Result<MeshRelayDecision<MeshClipboardRelay>, MeshError> {
        relay.validate()?;
        let computed = *blake3::hash(relay.text.as_bytes()).as_bytes();
        if computed != relay.blake3_hash {
            return Err(MeshError::HashMismatch);
        }
        if !self.check_origin(relay.origin)? {
            return Ok(MeshRelayDecision {
                accepted: false,
                forward: None,
            });
        }
        let forward = if relay.origin.hop_count < MAX_MESH_HOPS {
            let mut next = relay.clone();
            next.origin.hop_count += 1;
            Some(next)
        } else {
            None
        };
        Ok(MeshRelayDecision {
            accepted: true,
            forward,
        })
    }

    pub fn accept_notification_relay(
        &mut self,
        relay: &MeshNotificationRelay,
    ) -> Result<MeshRelayDecision<MeshNotificationRelay>, MeshError> {
        relay.validate()?;
        if !self.check_origin(relay.origin)? {
            return Ok(MeshRelayDecision {
                accepted: false,
                forward: None,
            });
        }
        let forward = if relay.origin.hop_count < MAX_MESH_HOPS {
            let mut next = relay.clone();
            next.origin.hop_count += 1;
            Some(next)
        } else {
            None
        };
        Ok(MeshRelayDecision {
            accepted: true,
            forward,
        })
    }
}

#[must_use]
pub fn mesh_manager_approval_signing_bytes(
    request_id: Uuid,
    manager_fp: CertFingerprint,
    target_fp: CertFingerprint,
    approved_caps: CapabilitySet,
    approved: bool,
    timestamp_ms: u64,
) -> Vec<u8> {
    let caps_bits = capability_set_to_u16(approved_caps);
    let mut out = Vec::with_capacity(MESH_MANAGER_APPROVAL_DOMAIN.len() + 16 + 32 + 32 + 2 + 1 + 8);
    out.extend_from_slice(MESH_MANAGER_APPROVAL_DOMAIN);
    out.extend_from_slice(request_id.as_bytes());
    out.extend_from_slice(&manager_fp.0);
    out.extend_from_slice(&target_fp.0);
    out.extend_from_slice(&caps_bits.to_le_bytes());
    out.push(u8::from(approved));
    out.extend_from_slice(&timestamp_ms.to_le_bytes());
    out
}

const fn capability_set_to_u16(set: CapabilitySet) -> u16 {
    const ALL_CAPS: [Capability; 11] = [
        Capability::Kvm,
        Capability::Clipboard,
        Capability::Files,
        Capability::Screen,
        Capability::Audio,
        Capability::Camera,
        Capability::Power,
        Capability::Unlock,
        Capability::Terminal,
        Capability::Telephony,
        Capability::PhoneNet,
    ];
    let mut bits = 0u16;
    let mut i = 0;
    while i < ALL_CAPS.len() {
        let cap = ALL_CAPS[i];
        if set.contains(cap) {
            bits |= cap as u16;
        }
        i += 1;
    }
    bits
}

#[derive(Debug, Default, Clone)]
pub struct MeshManagerAcl {
    managers: HashMap<CertFingerprint, Vec<u8>>,
    seen_approvals: VecDeque<Uuid>,
    seen_approval_set: HashSet<Uuid>,
}

impl MeshManagerAcl {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn approve_manager(&mut self, cert_der: &[u8]) -> Result<CertFingerprint, MeshError> {
        if cert_der.is_empty() || cert_der.len() > MAX_CERT_DER_BYTES {
            return Err(MeshError::Proto(ProtoError::Identity(
                "manager certificate DER empty or oversized".into(),
            )));
        }
        let fp = CertFingerprint::from_der(cert_der);
        self.managers.insert(fp, cert_der.to_vec());
        Ok(fp)
    }

    pub fn revoke_manager(&mut self, fp: &CertFingerprint) -> bool {
        self.managers.remove(fp).is_some()
    }

    #[must_use]
    pub fn is_approved_manager(&self, fp: &CertFingerprint) -> bool {
        self.managers.contains_key(fp)
    }

    #[must_use]
    pub fn approved_managers(&self) -> Vec<CertFingerprint> {
        let mut list: Vec<_> = self.managers.keys().copied().collect();
        list.sort_by_key(|fp| fp.0);
        list
    }

    pub fn verify_approval(
        &mut self,
        approval: &MeshManagerApproval,
        manager_cert_der: &[u8],
    ) -> Result<(), MeshError> {
        approval.validate()?;
        let Some(pinned_der) = self.managers.get(&approval.manager_fp) else {
            return Err(MeshError::UnapprovedManager(approval.manager_fp));
        };
        let derived_fp = CertFingerprint::from_der(manager_cert_der);
        if derived_fp != approval.manager_fp || pinned_der.as_slice() != manager_cert_der {
            return Err(MeshError::ManagerMismatch);
        }
        if self.seen_approval_set.contains(&approval.request_id) {
            return Err(MeshError::ReplayDetected(approval.request_id));
        }

        let msg = mesh_manager_approval_signing_bytes(
            approval.request_id,
            approval.manager_fp,
            approval.target_fp,
            approval.approved_caps,
            approval.approved,
            approval.timestamp_ms,
        );
        let verified_fp =
            verify_cert_ed25519_signature(manager_cert_der, &msg, &approval.signature)?;
        if verified_fp != approval.manager_fp {
            return Err(MeshError::ManagerMismatch);
        }

        if self.seen_approvals.len() >= MAX_APPROVAL_REPLAY_CACHE
            && let Some(old) = self.seen_approvals.pop_front()
        {
            self.seen_approval_set.remove(&old);
        }
        self.seen_approval_set.insert(approval.request_id);
        self.seen_approvals.push_back(approval.request_id);
        Ok(())
    }

    pub fn authorize_power_action(
        &self,
        actor_fp: &CertFingerprint,
        granted_caps: CapabilitySet,
    ) -> Result<(), MeshError> {
        granted_caps.require(Capability::Power)?;
        if !self.is_approved_manager(actor_fp) {
            return Err(MeshError::UnapprovedManager(*actor_fp));
        }
        Ok(())
    }

    pub fn authorize_wol(
        &self,
        actor_fp: &CertFingerprint,
        granted_caps: CapabilitySet,
        cmd: &WakeOnLanCommand,
    ) -> Result<(), MeshError> {
        self.authorize_power_action(actor_fp, granted_caps)?;
        cmd.validate()?;
        Ok(())
    }
}
