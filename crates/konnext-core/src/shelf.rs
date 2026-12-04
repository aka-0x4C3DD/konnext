use std::path::PathBuf;

use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::FileEntryMeta;
use konnext_proto::{AccessDenied, Capability, CapabilitySet};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfItem {
    pub path: PathBuf,
    pub file_name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFileOffer {
    pub transfer_id: Uuid,
    pub from_peer: CertFingerprint,
    pub from_name: String,
    pub files: Vec<FileEntryMeta>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferStatus {
    PendingApproval,
    InProgress,
    Completed(PathBuf),
    Declined,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferRecord {
    pub transfer_id: Uuid,
    pub peer_fp: CertFingerprint,
    pub file_name: String,
    pub total_bytes: u64,
    pub outgoing: bool,
    pub status: TransferStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferDisposition {
    AutoAccept,
    PromptUser,
}

pub fn evaluate_incoming_offer(
    granted_caps: CapabilitySet,
    auto_accept_files: bool,
    auto_accept_cap_bytes: u64,
    files: &[FileEntryMeta],
) -> Result<OfferDisposition, AccessDenied> {
    granted_caps.require(Capability::Files)?;
    if !auto_accept_files {
        return Ok(OfferDisposition::PromptUser);
    }
    let total: u64 = files.iter().fold(0u64, |acc, f| acc.saturating_add(f.size));
    if total <= auto_accept_cap_bytes {
        Ok(OfferDisposition::AutoAccept)
    } else {
        Ok(OfferDisposition::PromptUser)
    }
}

#[derive(Debug, Default)]
pub struct FileShelfState {
    pub staged: Vec<ShelfItem>,
    pub copied_selection: Vec<ShelfItem>,
    pub pending_offers: Vec<PendingFileOffer>,
    pub transfers: Vec<TransferRecord>,
}

impl FileShelfState {
    pub fn stage_paths(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if let Some(item) = validate_shelf_item(path)
                && !self.staged.iter().any(|s| s.path == item.path)
            {
                self.staged.push(item);
            }
        }
    }

    pub fn remove_staged(&mut self, path: &PathBuf) {
        let canon = std::fs::canonicalize(path).ok();
        self.staged
            .retain(|item| &item.path != path && canon.as_ref() != Some(&item.path));
    }

    /// Stage selected regular files for `Ctrl+Alt+C` cross-device file copy.
    pub fn copy_selection(&mut self, paths: &[PathBuf]) -> usize {
        self.copied_selection.clear();
        for path in paths {
            if let Some(item) = validate_shelf_item(path)
                && !self.copied_selection.iter().any(|s| s.path == item.path)
            {
                self.copied_selection.push(item);
            }
        }
        self.copied_selection.len()
    }

    /// Move/copy `Ctrl+Alt+C` selection onto the active File Shelf for `Ctrl+Alt+V` transfer.
    pub fn paste_selection_to_shelf(&mut self) -> Vec<PathBuf> {
        let mut pasted = Vec::new();
        for item in &self.copied_selection {
            if !self.staged.iter().any(|s| s.path == item.path) {
                self.staged.push(item.clone());
            }
            pasted.push(item.path.clone());
        }
        pasted
    }

    #[must_use]
    pub fn copied_paths(&self) -> Vec<PathBuf> {
        self.copied_selection
            .iter()
            .map(|s| s.path.clone())
            .collect()
    }
}

fn validate_shelf_item(path: &PathBuf) -> Option<ShelfItem> {
    let canon = std::fs::canonicalize(path).ok()?;
    let meta = std::fs::metadata(&canon).ok()?;
    if !meta.is_file() {
        return None;
    }
    let file_name = canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    Some(ShelfItem {
        path: canon,
        file_name,
        size: meta.len(),
    })
}
