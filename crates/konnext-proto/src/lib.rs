pub mod desktop_deep;
pub mod diagnostics;
pub mod drive;
pub mod error;
pub mod identity;
pub mod media;
pub mod message;
pub mod mobile;
pub mod offnet;
pub mod pairing;
pub mod phase4;
pub mod screen;
pub mod terminal;
pub mod transport;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const APP_ID: &str = "org.konnext.Konnext";
pub const PROTOCOL_VERSION: u16 = 1;
pub const DEFAULT_QUIC_PORT: u16 = 47900;
pub const DEFAULT_DISCOVERY_PORT: u16 = 47901;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u16)]
pub enum Capability {
    Kvm = 1 << 0,
    Clipboard = 1 << 1,
    Files = 1 << 2,
    Screen = 1 << 3,
    Audio = 1 << 4,
    Camera = 1 << 5,
    Power = 1 << 6,
    Unlock = 1 << 7,
    Terminal = 1 << 8,
    Telephony = 1 << 9,
    PhoneNet = 1 << 10,
}

const KNOWN_CAPABILITY_MASK: u16 = (Capability::Kvm as u16)
    | (Capability::Clipboard as u16)
    | (Capability::Files as u16)
    | (Capability::Screen as u16)
    | (Capability::Audio as u16)
    | (Capability::Camera as u16)
    | (Capability::Power as u16)
    | (Capability::Unlock as u16)
    | (Capability::Terminal as u16)
    | (Capability::Telephony as u16)
    | (Capability::PhoneNet as u16);

#[derive(Debug, Error, PartialEq, Eq)]
#[error("peer lacks required capability: {0:?}")]
pub struct AccessDenied(pub Capability);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CapabilitySet(u16);

impl<'de> Deserialize<'de> for CapabilitySet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u16::deserialize(deserializer).map(Self::from_bits_truncate)
    }
}

impl CapabilitySet {
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    #[must_use]
    pub const fn default_desk() -> Self {
        Self((Capability::Kvm as u16) | (Capability::Clipboard as u16) | (Capability::Files as u16))
    }

    #[must_use]
    pub const fn from_bits_truncate(bits: u16) -> Self {
        Self(bits & KNOWN_CAPABILITY_MASK)
    }

    #[must_use]
    pub const fn contains(self, cap: Capability) -> bool {
        (self.0 & (cap as u16)) != 0
    }

    pub const fn grant(&mut self, cap: Capability) {
        self.0 |= cap as u16;
    }

    pub const fn revoke(&mut self, cap: Capability) {
        self.0 &= !(cap as u16);
    }

    pub const fn require(self, cap: Capability) -> Result<(), AccessDenied> {
        if self.contains(cap) {
            Ok(())
        } else {
            Err(AccessDenied(cap))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_set_denies_all_capabilities_by_default() {
        let caps = CapabilitySet::empty();
        assert_eq!(
            caps.require(Capability::Kvm),
            Err(AccessDenied(Capability::Kvm))
        );
        assert!(!caps.contains(Capability::Clipboard));
    }

    #[test]
    fn grant_and_revoke_update_acl_state() {
        let mut caps = CapabilitySet::empty();
        caps.grant(Capability::Kvm);
        caps.grant(Capability::Clipboard);

        assert!(caps.contains(Capability::Kvm));
        assert!(caps.require(Capability::Clipboard).is_ok());
        assert_eq!(
            caps.require(Capability::Unlock),
            Err(AccessDenied(Capability::Unlock))
        );

        caps.revoke(Capability::Clipboard);
        assert!(!caps.contains(Capability::Clipboard));
        assert!(caps.contains(Capability::Kvm));
    }

    #[test]
    fn unknown_bits_are_masked_and_roundtrip_preserves_grants() {
        let masked = CapabilitySet::from_bits_truncate(0xFFFF);
        assert!(masked.contains(Capability::Unlock));
        assert!(masked.contains(Capability::Terminal));
        assert!(masked.contains(Capability::Telephony));
        assert!(masked.contains(Capability::PhoneNet));
        assert_eq!(masked, CapabilitySet::from_bits_truncate(0x07FF));

        let mut caps = CapabilitySet::empty();
        caps.grant(Capability::Files);
        caps.grant(Capability::Power);
        let json = serde_json::to_string(&caps).expect("serialize capability set");
        let decoded: CapabilitySet =
            serde_json::from_str(&json).expect("deserialize capability set");
        assert_eq!(decoded, caps);
    }

    #[test]
    fn default_desk_grants_only_everyday_capabilities() {
        let caps = CapabilitySet::default_desk();
        assert!(caps.contains(Capability::Kvm));
        assert!(caps.contains(Capability::Clipboard));
        assert!(caps.contains(Capability::Files));

        assert_eq!(
            caps.require(Capability::Screen),
            Err(AccessDenied(Capability::Screen))
        );
        assert_eq!(
            caps.require(Capability::Audio),
            Err(AccessDenied(Capability::Audio))
        );
        assert_eq!(
            caps.require(Capability::Camera),
            Err(AccessDenied(Capability::Camera))
        );
        assert_eq!(
            caps.require(Capability::Power),
            Err(AccessDenied(Capability::Power))
        );
        assert_eq!(
            caps.require(Capability::Unlock),
            Err(AccessDenied(Capability::Unlock))
        );
    }

    #[test]
    fn terminal_is_denied_by_default_and_needs_explicit_grant() {
        assert_eq!(Capability::Terminal as u16, 1 << 8);
        assert_eq!(
            CapabilitySet::default_desk().require(Capability::Terminal),
            Err(AccessDenied(Capability::Terminal))
        );
        assert!(!CapabilitySet::empty().contains(Capability::Terminal));

        let mut caps = CapabilitySet::default_desk();
        caps.grant(Capability::Terminal);
        assert!(caps.require(Capability::Terminal).is_ok());
        let json = serde_json::to_string(&caps).expect("serialize capability set");
        let decoded: CapabilitySet = serde_json::from_str(&json).expect("deserialize");
        assert!(decoded.contains(Capability::Terminal));
        assert_eq!(decoded, caps);

        caps.revoke(Capability::Terminal);
        assert_eq!(caps, CapabilitySet::default_desk());
    }
}
