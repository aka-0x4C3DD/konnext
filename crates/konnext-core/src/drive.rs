//! Konnext Drive: per-folder index, version vectors, deterministic conflict copies and
//! the pure sync planner. Network transfer lives in [`crate::drive_sync`].
//!
//! Policy: a deletion never beats an edit. Only a delete that strictly dominates the
//! local version of an unmodified file moves it (to the OS Trash). Nothing here ever
//! unlinks a user file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use konnext_net::error::NetError;
use konnext_platform::shared_root::{SandboxError, SharedRoot};
use konnext_proto::AccessDenied;
use konnext_proto::drive::{
    DriveConflictNotice, DriveFileRecord, DriveFolderMeta, DriveSyncManifest,
    MAX_DRIVE_MANIFEST_RECORDS, MAX_DRIVE_PATH_BYTES, MAX_SHARED_FOLDERS,
};
use konnext_proto::error::ProtoError;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;
use uuid::Uuid;

const PART_SUFFIX: &str = ".konnext.part";
const MAX_REMEMBERED_CONFLICTS: usize = 200;
const RACILY_CLEAN_WINDOW_MS: u64 = 2_000;

#[derive(Debug, Error)]
pub enum DriveError {
    #[error(transparent)]
    Sandbox(#[from] SandboxError),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("network error: {0}")]
    Net(#[from] NetError),
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
    #[error(transparent)]
    Access(#[from] AccessDenied),
    #[error("at most {MAX_SHARED_FOLDERS} shared folders are allowed")]
    TooManyFolders,
    #[error("folder is already shared or overlaps another shared folder: {0}")]
    Overlap(String),
    #[error("unknown shared folder {0}")]
    UnknownFolder(Uuid),
    #[error("{0} was modified locally since the plan was made; skipped")]
    LocallyModified(String),
    #[error("file not available for sync: {0}")]
    NotAvailable(String),
    #[error("drive sync protocol violation: {0}")]
    Protocol(String),
    #[error("timed out waiting for the peer: {0}")]
    Timeout(&'static str),
    #[error("unsolicited message rejected: {0}")]
    Unsolicited(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Causality {
    /// `self` has seen everything `other` has, plus more.
    Dominates,
    Dominated,
    Equal,
    Concurrent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionVector(BTreeMap<String, u64>);

impl VersionVector {
    #[must_use]
    pub fn from_map(map: &BTreeMap<String, u64>) -> Self {
        Self(map.clone())
    }

    #[must_use]
    pub fn into_map(self) -> BTreeMap<String, u64> {
        self.0
    }

    #[must_use]
    pub fn get(&self, device_id: &str) -> u64 {
        self.0.get(device_id).copied().unwrap_or(0)
    }

    pub fn bump(&mut self, device_id: &str) {
        let slot = self.0.entry(device_id.to_string()).or_insert(0);
        *slot = slot.saturating_add(1);
    }

    pub fn merge(&mut self, other: &Self) {
        for (device, counter) in &other.0 {
            let slot = self.0.entry(device.clone()).or_insert(0);
            *slot = (*slot).max(*counter);
        }
    }

    #[must_use]
    pub fn compare(&self, other: &Self) -> Causality {
        let (mut ahead, mut behind) = (false, false);
        for device in self.0.keys().chain(other.0.keys()) {
            let (a, b) = (self.get(device), other.get(device));
            ahead |= a > b;
            behind |= a < b;
        }
        match (ahead, behind) {
            (false, false) => Causality::Equal,
            (true, false) => Causality::Dominates,
            (false, true) => Causality::Dominated,
            (true, true) => Causality::Concurrent,
        }
    }
}

/// What the local side must do for one remote record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncAction {
    /// Remote strictly dominates (or the file is new here): fetch its content.
    Download(DriveFileRecord),
    /// A strictly-dominating remote delete of an unmodified local file: OS Trash.
    TrashLocal(DriveFileRecord),
    /// Concurrent edits and the local version lost the deterministic tie-break:
    /// keep it as a conflict copy, then fetch the winner.
    ConflictThenDownload {
        remote: DriveFileRecord,
        conflict_path: String,
    },
    /// Same content (or both deleted): only merge the version vectors.
    AdoptVersion(DriveFileRecord),
    /// A local edit concurrent with a remote delete: the edit wins and is re-announced.
    Resurrect(DriveFileRecord),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub changed: usize,
    /// Entries that cannot be synced (symlinks, non-UTF-8 or unsafe names, `.part` files).
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IndexEntry {
    record: DriveFileRecord,
    disk_size: u64,
    disk_mtime_ms: u64,
}

pub struct DriveFolder {
    meta: DriveFolderMeta,
    path: PathBuf,
    root: SharedRoot,
    device_id: String,
    device_name: String,
    entries: BTreeMap<String, IndexEntry>,
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn hash_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(fs::File::open(path)?)?;
    Ok(*hasher.finalize().as_bytes())
}

fn is_syncable_path(rel: &str) -> bool {
    !rel.is_empty()
        && rel.len() <= MAX_DRIVE_PATH_BYTES
        && !rel.contains([':', '\\', '\0'])
        && !rel.starts_with('/')
        && rel
            .split('/')
            .all(|c| !c.is_empty() && c != "." && c != "..")
}

fn sanitize_device(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "device".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Deterministic conflict-copy name: `name (conflict from <Device> YYYY-MM-DD HHMM).ext`
/// (UTC, from the losing version's modification time). `attempt > 1` appends `#n`.
#[must_use]
pub fn conflict_name(relative: &str, device: &str, modified_ms: u64, attempt: u32) -> String {
    let (dir, file) = relative
        .rsplit_once('/')
        .map_or(("", relative), |(d, f)| (d, f));
    let (stem, ext) = match file.rfind('.') {
        Some(i) if i > 0 => file.split_at(i),
        _ => (file, ""),
    };
    let stamp = i64::try_from(modified_ms / 1000)
        .ok()
        .and_then(|s| OffsetDateTime::from_unix_timestamp(s).ok())
        .map_or_else(
            || "unknown-time".to_string(),
            |t| {
                format!(
                    "{:04}-{:02}-{:02} {:02}{:02}",
                    t.year(),
                    u8::from(t.month()),
                    t.day(),
                    t.hour(),
                    t.minute()
                )
            },
        );
    let dir = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    let n = if attempt > 1 {
        format!(" #{attempt}")
    } else {
        String::new()
    };
    format!(
        "{dir}{stem} (conflict from {} {stamp}{n}){ext}",
        sanitize_device(device)
    )
}

/// Deterministic tie-break for concurrent edits; both devices compute the same winner.
fn remote_wins(local: &DriveFileRecord, remote: &DriveFileRecord) -> bool {
    (remote.modified_ms, remote.blake3_hash) > (local.modified_ms, local.blake3_hash)
}

fn concurrent_action(local: &DriveFileRecord, remote: &DriveFileRecord) -> Option<SyncAction> {
    match (local.deleted, remote.deleted) {
        (true, true) => Some(SyncAction::AdoptVersion(remote.clone())),
        // An edit always resurrects a concurrently deleted file.
        (true, false) => Some(SyncAction::Download(remote.clone())),
        (false, true) => Some(SyncAction::Resurrect(remote.clone())),
        (false, false) if local.blake3_hash == remote.blake3_hash => {
            Some(SyncAction::AdoptVersion(remote.clone()))
        }
        (false, false) if remote_wins(local, remote) => Some(SyncAction::ConflictThenDownload {
            remote: remote.clone(),
            conflict_path: conflict_name(
                &local.relative_path,
                &local.origin_device_name,
                local.modified_ms,
                1,
            ),
        }),
        (false, false) => None,
    }
}

/// Decide what the local side must do about `remote`, given its own `local` record.
#[must_use]
pub fn decide(local: Option<&DriveFileRecord>, remote: &DriveFileRecord) -> Option<SyncAction> {
    let Some(local) = local else {
        return Some(if remote.deleted {
            SyncAction::AdoptVersion(remote.clone())
        } else {
            SyncAction::Download(remote.clone())
        });
    };
    let lvv = VersionVector::from_map(&local.version_vector);
    let rvv = VersionVector::from_map(&remote.version_vector);
    match lvv.compare(&rvv) {
        Causality::Equal | Causality::Dominates => None,
        Causality::Dominated => Some(match (local.deleted, remote.deleted) {
            (false, false) if local.blake3_hash == remote.blake3_hash => {
                SyncAction::AdoptVersion(remote.clone())
            }
            (_, false) => SyncAction::Download(remote.clone()),
            (false, true) => SyncAction::TrashLocal(remote.clone()),
            (true, true) => SyncAction::AdoptVersion(remote.clone()),
        }),
        Causality::Concurrent => concurrent_action(local, remote),
    }
}

impl DriveFolder {
    fn open(
        meta: DriveFolderMeta,
        path: &Path,
        device_id: &str,
        device_name: &str,
        entries: BTreeMap<String, IndexEntry>,
    ) -> Result<Self, DriveError> {
        let root = SharedRoot::open(path, meta.read_only)?;
        Ok(Self {
            meta,
            path: root.root().to_path_buf(),
            root,
            device_id: device_id.to_string(),
            device_name: device_name.to_string(),
            entries,
        })
    }

    #[must_use]
    pub const fn meta(&self) -> &DriveFolderMeta {
        &self.meta
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub const fn root(&self) -> &SharedRoot {
        &self.root
    }

    #[must_use]
    pub fn record(&self, relative: &str) -> Option<&DriveFileRecord> {
        self.entries.get(relative).map(|e| &e.record)
    }

    /// Walk the folder and update the index: new/edited files bump the local counter,
    /// vanished files become tombstones.
    pub fn rescan(&mut self, now_ms: u64) -> Result<ScanReport, DriveError> {
        let mut report = ScanReport::default();
        let mut seen = BTreeSet::new();
        let mut dirs = vec![(self.path.clone(), String::new())];
        while let Some((dir, prefix)) = dirs.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let raw_name = entry.file_name();
                let Some(name) = raw_name.to_str() else {
                    report.skipped.push(raw_name.to_string_lossy().into_owned());
                    continue;
                };
                let rel = if prefix.is_empty() {
                    name.to_string()
                } else {
                    format!("{prefix}/{name}")
                };
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    dirs.push((entry.path(), rel));
                } else if kind.is_file() && !name.ends_with(PART_SUFFIX) && is_syncable_path(&rel) {
                    self.scan_file(&rel, &entry.path(), now_ms, &mut report)?;
                    seen.insert(rel);
                } else {
                    report.skipped.push(rel);
                }
            }
        }
        self.mark_deleted(&seen, now_ms, &mut report);
        Ok(report)
    }

    fn scan_file(
        &mut self,
        rel: &str,
        path: &Path,
        now_ms: u64,
        report: &mut ScanReport,
    ) -> Result<(), DriveError> {
        let md = fs::metadata(path)?;
        let (size, mtime) = (md.len(), mtime_ms(&md));
        let prev = self.entries.get(rel);
        let settled = mtime != 0 && now_ms.saturating_sub(mtime) > RACILY_CLEAN_WINDOW_MS;
        if settled
            && prev.is_some_and(|e| {
                !e.record.deleted && e.disk_size == size && e.disk_mtime_ms == mtime
            })
        {
            return Ok(());
        }
        let hash = hash_file(path)?;
        let mut record = match prev {
            Some(e) if !e.record.deleted && e.record.blake3_hash == hash => e.record.clone(),
            other => {
                report.changed += 1;
                let mut vv = other.map_or_else(VersionVector::default, |e| {
                    VersionVector::from_map(&e.record.version_vector)
                });
                vv.bump(&self.device_id);
                DriveFileRecord {
                    relative_path: rel.to_string(),
                    size,
                    modified_ms: now_ms.max(mtime),
                    blake3_hash: hash,
                    version_vector: vv.into_map(),
                    deleted: false,
                    origin_device_name: self.device_name.clone(),
                }
            }
        };
        record.size = size;
        self.entries.insert(
            rel.to_string(),
            IndexEntry {
                record,
                disk_size: size,
                disk_mtime_ms: mtime,
            },
        );
        Ok(())
    }

    fn mark_deleted(&mut self, seen: &BTreeSet<String>, now_ms: u64, report: &mut ScanReport) {
        for (rel, entry) in &mut self.entries {
            if entry.record.deleted || seen.contains(rel) {
                continue;
            }
            let mut vv = VersionVector::from_map(&entry.record.version_vector);
            vv.bump(&self.device_id);
            entry.record.version_vector = vv.into_map();
            entry.record.deleted = true;
            entry.record.size = 0;
            entry.record.blake3_hash = [0; 32];
            entry.record.modified_ms = now_ms;
            entry
                .record
                .origin_device_name
                .clone_from(&self.device_name);
            entry.disk_size = 0;
            entry.disk_mtime_ms = 0;
            report.changed += 1;
        }
    }

    /// Index records (including tombstones) split into wire-sized manifest parts; there
    /// is always at least one part, and the final one has `last == true`.
    #[must_use]
    pub fn manifest_parts(&self) -> Vec<DriveSyncManifest> {
        let records: Vec<DriveFileRecord> =
            self.entries.values().map(|e| e.record.clone()).collect();
        let chunks: Vec<&[DriveFileRecord]> = if records.is_empty() {
            vec![&[]]
        } else {
            records.chunks(MAX_DRIVE_MANIFEST_RECORDS).collect()
        };
        let total = chunks.len();
        chunks
            .into_iter()
            .enumerate()
            .map(|(i, chunk)| DriveSyncManifest {
                folder_id: self.meta.folder_id,
                part: u32::try_from(i).unwrap_or(u32::MAX),
                last: i + 1 == total,
                records: chunk.to_vec(),
            })
            .collect()
    }

    /// Plan the local work for a peer's full record list. A read-only share never
    /// applies remote changes.
    #[must_use]
    pub fn plan(&self, remote: &[DriveFileRecord]) -> Vec<SyncAction> {
        if self.meta.read_only {
            return Vec::new();
        }
        remote
            .iter()
            .filter_map(|r| decide(self.record(&r.relative_path), r))
            .collect()
    }

    /// `true` when the file on disk still matches the size and BLAKE3 digest recorded at
    /// scan time (or is still absent for a tombstone / unknown entry).
    #[must_use]
    pub fn is_unmodified(&self, relative: &str) -> bool {
        let Some(entry) = self.entries.get(relative) else {
            return !self.path_exists(relative);
        };
        if entry.record.deleted {
            return !self.path_exists(relative);
        }
        let Ok(path) = self.root.resolve(relative) else {
            return false;
        };
        let Ok(md) = fs::metadata(&path) else {
            return false;
        };
        md.len() == entry.disk_size && hash_file(&path).ok() == Some(entry.record.blake3_hash)
    }

    fn path_exists(&self, relative: &str) -> bool {
        self.root
            .resolve(relative)
            .is_ok_and(|p| fs::symlink_metadata(p).is_ok())
    }

    /// Path and record of a live, unmodified file a peer asked for.
    pub fn file_for_request(
        &self,
        relative: &str,
    ) -> Result<(PathBuf, DriveFileRecord), DriveError> {
        let path = self.root.resolve(relative)?;
        let record = self
            .record(relative)
            .filter(|r| !r.deleted)
            .ok_or_else(|| DriveError::NotAvailable(relative.to_string()))?;
        if !self.is_unmodified(relative) || !path.is_file() {
            return Err(DriveError::NotAvailable(relative.to_string()));
        }
        Ok((path, record.clone()))
    }

    /// Guard before a download replaces the local file.
    pub fn ensure_replaceable(&self, relative: &str) -> Result<(), DriveError> {
        self.root.resolve(relative)?;
        if self.is_unmodified(relative) {
            Ok(())
        } else {
            Err(DriveError::LocallyModified(relative.to_string()))
        }
    }

    /// Strictly-dominating remote delete: verify the file is unmodified, then OS Trash.
    pub fn trash_local(&mut self, remote: &DriveFileRecord) -> Result<(), DriveError> {
        let rel = &remote.relative_path;
        if !self.is_unmodified(rel) {
            return Err(DriveError::LocallyModified(rel.clone()));
        }
        self.root.ensure_writable()?;
        if self.path_exists(rel) {
            self.root.trash(rel)?;
        }
        self.entries.insert(
            rel.clone(),
            IndexEntry {
                record: remote.clone(),
                disk_size: 0,
                disk_mtime_ms: 0,
            },
        );
        Ok(())
    }

    /// Rename the losing local version to its conflict copy, index the copy, and return
    /// both the conflict notice and the merged winning record to install after download.
    pub fn stash_conflict(
        &mut self,
        remote: &DriveFileRecord,
    ) -> Result<(DriveConflictNotice, DriveFileRecord), DriveError> {
        let rel = &remote.relative_path;
        let local = self
            .record(rel)
            .filter(|r| !r.deleted)
            .cloned()
            .ok_or_else(|| DriveError::NotAvailable(rel.clone()))?;
        if !self.is_unmodified(rel) {
            return Err(DriveError::LocallyModified(rel.clone()));
        }
        self.root.ensure_writable()?;
        let source = self.root.resolve(rel)?;
        let (copy_rel, copy_path) = (1..)
            .map(|n| conflict_name(rel, &local.origin_device_name, local.modified_ms, n))
            .find_map(|candidate| {
                let path = self.root.resolve(&candidate).ok()?;
                fs::symlink_metadata(&path)
                    .is_err()
                    .then_some((candidate, path))
            })
            .ok_or_else(|| DriveError::NotAvailable(rel.clone()))?;
        fs::rename(&source, &copy_path)?;
        self.entries.remove(rel);

        let md = fs::metadata(&copy_path)?;
        let mut copy_vv = VersionVector::default();
        copy_vv.bump(&self.device_id);
        let copy_record = DriveFileRecord {
            relative_path: copy_rel.clone(),
            version_vector: copy_vv.into_map(),
            ..local.clone()
        };
        self.entries.insert(
            copy_rel.clone(),
            IndexEntry {
                record: copy_record,
                disk_size: md.len(),
                disk_mtime_ms: mtime_ms(&md),
            },
        );

        let mut merged_vv = VersionVector::from_map(&local.version_vector);
        merged_vv.merge(&VersionVector::from_map(&remote.version_vector));
        let mut resolved_remote = remote.clone();
        resolved_remote.version_vector = merged_vv.into_map();

        let notice = DriveConflictNotice {
            folder_id: self.meta.folder_id,
            relative_path: rel.clone(),
            conflict_copy_path: copy_rel,
            remote_device_name: remote.origin_device_name.clone(),
        };
        tracing::info!(
            event = "drive_conflict_created",
            folder_id = %notice.folder_id,
            relative_path = %notice.relative_path,
            conflict_copy_path = %notice.conflict_copy_path,
            remote_device = %notice.remote_device_name,
            "preserved losing edit as conflict copy"
        );
        Ok((notice, resolved_remote))
    }

    /// The downloaded bytes are in place: index them under the remote's record.
    pub fn finish_download(&mut self, remote: &DriveFileRecord) -> Result<(), DriveError> {
        let path = self.root.resolve(&remote.relative_path)?;
        let md = fs::metadata(path)?;
        self.entries.insert(
            remote.relative_path.clone(),
            IndexEntry {
                record: remote.clone(),
                disk_size: md.len(),
                disk_mtime_ms: mtime_ms(&md),
            },
        );
        Ok(())
    }

    /// Merge the remote version vector into the local record (same content / both deleted).
    pub fn adopt(&mut self, remote: &DriveFileRecord) {
        if let Some(entry) = self.entries.get_mut(&remote.relative_path) {
            let mut vv = VersionVector::from_map(&entry.record.version_vector);
            vv.merge(&VersionVector::from_map(&remote.version_vector));
            entry.record.version_vector = vv.into_map();
        } else {
            self.entries.insert(
                remote.relative_path.clone(),
                IndexEntry {
                    record: remote.clone(),
                    disk_size: 0,
                    disk_mtime_ms: 0,
                },
            );
        }
    }

    /// A local edit concurrent with a remote delete: dominate the tombstone.
    pub fn resurrect(&mut self, remote: &DriveFileRecord) {
        if let Some(entry) = self.entries.get_mut(&remote.relative_path) {
            let mut vv = VersionVector::from_map(&entry.record.version_vector);
            vv.merge(&VersionVector::from_map(&remote.version_vector));
            vv.bump(&self.device_id);
            entry.record.version_vector = vv.into_map();
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedFolder {
    meta: DriveFolderMeta,
    path: PathBuf,
    entries: BTreeMap<String, IndexEntry>,
}

#[derive(Serialize, Deserialize, Default)]
struct DriveState {
    folders: Vec<PersistedFolder>,
    conflicts: Vec<DriveConflictNotice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveFolderSummary {
    pub folder_id: Uuid,
    pub name: String,
    pub path: PathBuf,
    pub read_only: bool,
    pub file_count: usize,
}

/// Up to [`MAX_SHARED_FOLDERS`] shared folders plus the conflicts seen so far,
/// persisted as one JSON file.
pub struct DriveManager {
    state_path: PathBuf,
    device_id: String,
    device_name: String,
    folders: Vec<DriveFolder>,
    conflicts: Vec<DriveConflictNotice>,
}

impl DriveManager {
    pub fn load_or_init(
        state_dir: &Path,
        device_id: &str,
        device_name: &str,
    ) -> Result<Self, DriveError> {
        fs::create_dir_all(state_dir)?;
        let state_path = state_dir.join("drive.json");
        let state: DriveState = match fs::read(&state_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => DriveState::default(),
            Err(e) => return Err(e.into()),
        };
        let folders = state
            .folders
            .into_iter()
            .map(|f| DriveFolder::open(f.meta, &f.path, device_id, device_name, f.entries))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            state_path,
            device_id: device_id.to_string(),
            device_name: device_name.to_string(),
            folders,
            conflicts: state.conflicts,
        })
    }

    pub fn save(&self) -> Result<(), DriveError> {
        let state = DriveState {
            folders: self
                .folders
                .iter()
                .map(|f| PersistedFolder {
                    meta: f.meta.clone(),
                    path: f.path.clone(),
                    entries: f.entries.clone(),
                })
                .collect(),
            conflicts: self.conflicts.clone(),
        };
        let tmp = self.state_path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&state)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.state_path)?;
        Ok(())
    }

    /// Share a local directory as a new folder (new id).
    pub fn add_folder(
        &mut self,
        path: &Path,
        name: &str,
        read_only: bool,
    ) -> Result<DriveFolderMeta, DriveError> {
        let meta = DriveFolderMeta {
            folder_id: Uuid::new_v4(),
            name: name.to_string(),
            read_only,
        };
        meta.validate()?;
        self.insert_folder(meta.clone(), path)?;
        Ok(meta)
    }

    /// Mirror a peer's folder (same id) into a local directory. The local copy applies
    /// the peer's changes even when the peer shares it read-only.
    pub fn mirror_folder(
        &mut self,
        remote: &DriveFolderMeta,
        path: &Path,
    ) -> Result<(), DriveError> {
        let meta = DriveFolderMeta {
            read_only: false,
            ..remote.clone()
        };
        meta.validate()?;
        self.insert_folder(meta, path)
    }

    fn insert_folder(&mut self, meta: DriveFolderMeta, path: &Path) -> Result<(), DriveError> {
        if self.folders.len() >= MAX_SHARED_FOLDERS {
            return Err(DriveError::TooManyFolders);
        }
        if self
            .folders
            .iter()
            .any(|f| f.meta.folder_id == meta.folder_id)
        {
            return Err(DriveError::Overlap(meta.name));
        }
        let mut folder = DriveFolder::open(
            meta,
            path,
            &self.device_id,
            &self.device_name,
            BTreeMap::new(),
        )?;
        if self
            .folders
            .iter()
            .any(|f| f.path.starts_with(&folder.path) || folder.path.starts_with(&f.path))
        {
            return Err(DriveError::Overlap(folder.path.display().to_string()));
        }
        folder.rescan(crate::engine::now_millis())?;
        self.folders.push(folder);
        self.save()
    }

    /// Stop sharing. The files on disk are never touched.
    pub fn remove_folder(&mut self, folder_id: Uuid) -> Result<(), DriveError> {
        let before = self.folders.len();
        self.folders.retain(|f| f.meta.folder_id != folder_id);
        if self.folders.len() == before {
            return Err(DriveError::UnknownFolder(folder_id));
        }
        self.save()
    }

    #[must_use]
    pub fn metas(&self) -> Vec<DriveFolderMeta> {
        self.folders.iter().map(|f| f.meta.clone()).collect()
    }

    #[must_use]
    pub fn folders(&self) -> &[DriveFolder] {
        &self.folders
    }

    pub fn folder(&self, folder_id: Uuid) -> Result<&DriveFolder, DriveError> {
        self.folders
            .iter()
            .find(|f| f.meta.folder_id == folder_id)
            .ok_or(DriveError::UnknownFolder(folder_id))
    }

    pub fn folder_mut(&mut self, folder_id: Uuid) -> Result<&mut DriveFolder, DriveError> {
        self.folders
            .iter_mut()
            .find(|f| f.meta.folder_id == folder_id)
            .ok_or(DriveError::UnknownFolder(folder_id))
    }

    pub fn rescan_all(&mut self, now_ms: u64) -> Result<Vec<ScanReport>, DriveError> {
        let reports = self
            .folders
            .iter_mut()
            .map(|f| f.rescan(now_ms))
            .collect::<Result<Vec<_>, _>>()?;
        self.save()?;
        Ok(reports)
    }

    #[must_use]
    pub fn conflicts(&self) -> &[DriveConflictNotice] {
        &self.conflicts
    }

    pub fn record_conflict(&mut self, notice: DriveConflictNotice) {
        if self.conflicts.len() >= MAX_REMEMBERED_CONFLICTS {
            self.conflicts.remove(0);
        }
        self.conflicts.push(notice);
    }

    #[must_use]
    pub fn summaries(&self) -> Vec<DriveFolderSummary> {
        self.folders
            .iter()
            .map(|f| DriveFolderSummary {
                folder_id: f.meta.folder_id,
                name: f.meta.name.clone(),
                path: f.path.clone(),
                read_only: f.meta.read_only,
                file_count: f.entries.values().filter(|e| !e.record.deleted).count(),
            })
            .collect()
    }

    pub fn set_read_only(
        &mut self,
        folder_id: Uuid,
        read_only: bool,
    ) -> Result<DriveFolderMeta, DriveError> {
        let folder = self.folder_mut(folder_id)?;
        folder.root = SharedRoot::open(&folder.path, read_only)?;
        folder.meta.read_only = read_only;
        let updated = folder.meta.clone();
        self.save()?;
        Ok(updated)
    }

    pub fn dismiss_conflict(
        &mut self,
        folder_id: Uuid,
        conflict_copy_path: &str,
    ) -> Result<bool, DriveError> {
        let before = self.conflicts.len();
        self.conflicts
            .retain(|c| !(c.folder_id == folder_id && c.conflict_copy_path == conflict_copy_path));
        let changed = self.conflicts.len() != before;
        if changed {
            self.save()?;
        }
        Ok(changed)
    }

    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
}
