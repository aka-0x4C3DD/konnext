use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ProtoError;
use crate::screen::{MAX_NAME_BYTES, check};

pub const MAX_SHARED_FOLDERS: usize = 10;
/// Records per `DriveSyncManifest` part; worst case stays well under `MAX_CONTROL_FRAME_BYTES`.
pub const MAX_DRIVE_MANIFEST_RECORDS: usize = 64;
pub const MAX_DRIVE_PATH_BYTES: usize = 512;
pub const MAX_VERSION_VECTOR_ENTRIES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveFolderMeta {
    pub folder_id: Uuid,
    pub name: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveFileRecord {
    pub relative_path: String,
    pub size: u64,
    pub modified_ms: u64,
    pub blake3_hash: [u8; 32],
    pub version_vector: BTreeMap<String, u64>,
    pub deleted: bool,
    pub origin_device_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveSyncManifest {
    pub folder_id: Uuid,
    pub part: u32,
    pub last: bool,
    pub records: Vec<DriveFileRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveRequestFile {
    pub folder_id: Uuid,
    pub relative_path: String,
    /// Bytes flow over the existing `FileRangeHeader`/`FileComplete` stream keyed by this id.
    pub transfer_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveConflictNotice {
    pub folder_id: Uuid,
    pub relative_path: String,
    pub conflict_copy_path: String,
    pub remote_device_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MountProtocol {
    WebDav,
    Sftp,
    Fuse,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountEndpointInfo {
    pub protocol: MountProtocol,
    /// TCP port for `WebDav`/`Sftp`; `0` for `Fuse` (served over the QUIC session).
    pub port: u16,
    pub auth_token_hash: [u8; 32],
    pub share_name: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountOffer {
    pub offer_id: Uuid,
    pub endpoint: MountEndpointInfo,
}

pub(crate) fn valid_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= MAX_DRIVE_PATH_BYTES
        && !p.starts_with('/')
        && !p.contains('\\')
        && !p.contains('\0')
        && !p.contains(':')
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= MAX_NAME_BYTES
}

impl DriveFolderMeta {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(valid_name(&self.name), "drive folder name out of range")
    }
}

impl DriveFileRecord {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_path(&self.relative_path)
                && self.version_vector.len() <= MAX_VERSION_VECTOR_ENTRIES
                && self.version_vector.keys().all(|k| valid_name(k))
                && self.origin_device_name.len() <= MAX_NAME_BYTES,
            "drive file record is not a safe relative path or exceeds bounds",
        )
    }
}

impl DriveSyncManifest {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.records.len() <= MAX_DRIVE_MANIFEST_RECORDS,
            "drive manifest part has too many records",
        )?;
        self.records.iter().try_for_each(DriveFileRecord::validate)
    }
}

impl DriveRequestFile {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_path(&self.relative_path),
            "drive request path is not a safe relative path",
        )
    }
}

impl DriveConflictNotice {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_path(&self.relative_path)
                && valid_path(&self.conflict_copy_path)
                && self.remote_device_name.len() <= MAX_NAME_BYTES,
            "drive conflict notice paths are not safe relative paths",
        )
    }
}

impl MountOffer {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let e = &self.endpoint;
        let port_ok = match e.protocol {
            MountProtocol::WebDav | MountProtocol::Sftp => e.port != 0,
            MountProtocol::Fuse => e.port == 0,
        };
        check(
            port_ok && valid_name(&e.share_name),
            "mount endpoint port or share name invalid",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::valid_path;

    #[test]
    fn valid_path_rejects_drive_prefixes_and_ntfs_streams() {
        assert!(valid_path("docs/report.txt"));
        assert!(!valid_path("C:foo"));
        assert!(!valid_path("report.txt:secret"));
        assert!(!valid_path("a/b:c/d"));
        assert!(!valid_path("../x"));
        assert!(!valid_path("/abs"));
    }
}
