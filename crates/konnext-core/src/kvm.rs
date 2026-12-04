use std::collections::{HashMap, HashSet};

use konnext_proto::desktop_deep::PortalReturnMode;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::{KvmDatagram, KvmReliableEvent, ScreenEdge};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CursorPortal {
    pub min_norm: f32,
    pub max_norm: f32,
}

impl CursorPortal {
    #[must_use]
    pub fn contains(self, norm: f32) -> bool {
        let lo = self.min_norm.min(self.max_norm).clamp(0.0, 1.0);
        let hi = self.min_norm.max(self.max_norm).clamp(0.0, 1.0);
        norm >= lo && norm <= hi
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JumpShortcut {
    pub label: String,
    pub peer_fp: CertFingerprint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerDockPlacement {
    pub peer_fp: CertFingerprint,
    pub edge: ScreenEdge,
    pub remote_width: u32,
    pub remote_height: u32,
    pub portal: Option<CursorPortal>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CrossingHit {
    pub peer_fp: CertFingerprint,
    pub local_edge: ScreenEdge,
    pub remote_edge: ScreenEdge,
    pub offset_norm: f32,
}

#[derive(Debug, Clone)]
pub struct LayoutMap {
    local: MonitorRect,
    placements: HashMap<ScreenEdge, PeerDockPlacement>,
}

impl LayoutMap {
    #[must_use]
    pub fn new(local: MonitorRect) -> Self {
        Self {
            local,
            placements: HashMap::new(),
        }
    }

    #[must_use]
    pub const fn local_rect(&self) -> MonitorRect {
        self.local
    }

    pub fn set_local_rect(&mut self, rect: MonitorRect) {
        self.local = rect;
    }

    pub fn dock_peer(&mut self, placement: PeerDockPlacement) {
        self.placements
            .retain(|_, p| p.peer_fp != placement.peer_fp);
        self.placements.insert(placement.edge, placement);
    }

    pub fn undock_peer(&mut self, fp: &CertFingerprint) {
        self.placements.retain(|_, p| &p.peer_fp != fp);
    }

    #[must_use]
    pub fn placements(&self) -> Vec<PeerDockPlacement> {
        self.placements.values().cloned().collect()
    }

    #[must_use]
    pub fn check_edge_crossing(&self, cursor_x: i32, cursor_y: i32) -> Option<CrossingHit> {
        self.check_edge_crossing_with_policy(
            cursor_x,
            cursor_y,
            false,
            PortalReturnMode::Both,
            false,
        )
    }

    #[must_use]
    pub fn check_edge_crossing_with_policy(
        &self,
        cursor_x: i32,
        cursor_y: i32,
        is_returning: bool,
        mode: PortalReturnMode,
        return_through_any_portal: bool,
    ) -> Option<CrossingHit> {
        let right_x = self.local.x + i32::try_from(self.local.width).unwrap_or(1920);
        let bottom_y = self.local.y + i32::try_from(self.local.height).unwrap_or(1080);

        let (local_edge, norm) = if cursor_x <= self.local.x {
            (
                ScreenEdge::Left,
                normalize(cursor_y, self.local.y, self.local.height),
            )
        } else if cursor_x >= right_x {
            (
                ScreenEdge::Right,
                normalize(cursor_y, self.local.y, self.local.height),
            )
        } else if cursor_y <= self.local.y {
            (
                ScreenEdge::Top,
                normalize(cursor_x, self.local.x, self.local.width),
            )
        } else if cursor_y >= bottom_y {
            (
                ScreenEdge::Bottom,
                normalize(cursor_x, self.local.x, self.local.width),
            )
        } else {
            return None;
        };

        let placement = self.placements.get(&local_edge)?;
        let enforce_portal = if is_returning {
            mode.applies_coming_back()
        } else {
            mode.applies_going_there()
        };

        if enforce_portal {
            let passed = if is_returning && return_through_any_portal {
                self.placements
                    .values()
                    .any(|p| p.portal.is_none_or(|portal| portal.contains(norm)))
            } else {
                placement.portal.is_none_or(|portal| portal.contains(norm))
            };
            if !passed {
                return None;
            }
        }

        Some(CrossingHit {
            peer_fp: placement.peer_fp,
            local_edge,
            remote_edge: opposite_edge(local_edge),
            offset_norm: norm,
        })
    }

    #[must_use]
    pub fn check_return_through_any_portal(
        &self,
        from_peer: CertFingerprint,
        remote_edge: ScreenEdge,
        offset_norm: f32,
        mode: PortalReturnMode,
        return_through_any_portal: bool,
    ) -> bool {
        let Some(placement) = self.placements.values().find(|p| p.peer_fp == from_peer) else {
            return false;
        };
        if opposite_edge(placement.edge) != remote_edge {
            return false;
        }
        if !mode.applies_coming_back() {
            return true;
        }
        if return_through_any_portal {
            self.placements
                .values()
                .any(|p| p.portal.is_none_or(|portal| portal.contains(offset_norm)))
        } else {
            placement
                .portal
                .is_none_or(|portal| portal.contains(offset_norm))
        }
    }
}

#[must_use]
pub const fn opposite_edge(edge: ScreenEdge) -> ScreenEdge {
    match edge {
        ScreenEdge::Left => ScreenEdge::Right,
        ScreenEdge::Right => ScreenEdge::Left,
        ScreenEdge::Top => ScreenEdge::Bottom,
        ScreenEdge::Bottom => ScreenEdge::Top,
    }
}

#[expect(clippy::cast_precision_loss)]
fn normalize(pos: i32, origin: i32, span: u32) -> f32 {
    if span == 0 {
        return 0.5;
    }
    ((pos - origin) as f32 / span as f32).clamp(0.0, 1.0)
}

#[derive(Debug, Default)]
pub struct DatagramSequenceFilter {
    epoch: u32,
    last_seq: u64,
    last_total_dx: i64,
    last_total_dy: i64,
}

impl DatagramSequenceFilter {
    /// Pointer deltas only; `GamepadInput` datagrams are sequenced by the gamepad consumer.
    pub fn apply(&mut self, dgram: &KvmDatagram) -> Option<(i32, i32)> {
        let KvmDatagram::PointerRunningTotal {
            session_epoch,
            seq,
            total_dx,
            total_dy,
        } = *dgram
        else {
            return None;
        };

        if session_epoch > self.epoch {
            self.epoch = session_epoch;
            self.last_seq = 0;
            self.last_total_dx = 0;
            self.last_total_dy = 0;
        } else if session_epoch < self.epoch {
            return None;
        }

        if seq <= self.last_seq {
            return None;
        }

        let dx = i32::try_from(total_dx - self.last_total_dx).unwrap_or(0);
        let dy = i32::try_from(total_dy - self.last_total_dy).unwrap_or(0);
        self.last_seq = seq;
        self.last_total_dx = total_dx;
        self.last_total_dy = total_dy;
        Some((dx, dy))
    }
}

#[derive(Debug, Default)]
pub struct ModifierGuard {
    held_scancodes: HashSet<u32>,
}

impl ModifierGuard {
    pub fn observe_key(&mut self, scancode: u32, pressed: bool) {
        if pressed {
            self.held_scancodes.insert(scancode);
        } else {
            self.held_scancodes.remove(&scancode);
        }
    }

    #[must_use]
    pub fn has_held_keys(&self) -> bool {
        !self.held_scancodes.is_empty()
    }

    pub fn release_all_event(&mut self) -> Option<KvmReliableEvent> {
        if self.held_scancodes.is_empty() {
            return None;
        }
        self.held_scancodes.clear();
        Some(KvmReliableEvent::ReleaseAllModifiers)
    }
}
