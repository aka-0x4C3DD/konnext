use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

pub const MAX_DROP_CHARS: usize = 8000;
const MAX_DROP_HISTORY: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropItem {
    pub id: Uuid,
    pub from_name: String,
    pub text: String,
    pub timestamp_ms: u64,
    pub from_local: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedDrop {
    items: Vec<DropItem>,
    tombstones: HashSet<Uuid>,
}

#[derive(Debug, Clone)]
pub struct DropRoom {
    root_dir: PathBuf,
    items: Vec<DropItem>,
    tombstones: HashSet<Uuid>,
}

impl DropRoom {
    pub fn load_or_init(root_dir: &Path) -> Result<Self, CoreError> {
        fs::create_dir_all(root_dir)?;
        let path = root_dir.join("drop.json");
        if path.exists() {
            let raw = fs::read_to_string(&path)?;
            let parsed: PersistedDrop = serde_json::from_str(&raw)?;
            return Ok(Self {
                root_dir: root_dir.to_path_buf(),
                items: parsed.items,
                tombstones: parsed.tombstones,
            });
        }
        Ok(Self {
            root_dir: root_dir.to_path_buf(),
            items: Vec::new(),
            tombstones: HashSet::new(),
        })
    }

    pub fn insert(&mut self, item: DropItem) -> Result<bool, CoreError> {
        if item.text.trim().is_empty() {
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Drop message cannot be empty",
            )));
        }
        if item.text.chars().count() > MAX_DROP_CHARS {
            return Err(CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Drop message exceeds {MAX_DROP_CHARS} character limit"),
            )));
        }
        if self.tombstones.contains(&item.id) || self.items.iter().any(|x| x.id == item.id) {
            return Ok(false);
        }
        self.items.insert(0, item);
        if self.items.len() > MAX_DROP_HISTORY {
            self.items.truncate(MAX_DROP_HISTORY);
        }
        self.save()?;
        Ok(true)
    }

    pub fn delete(&mut self, id: Uuid) -> Result<bool, CoreError> {
        let before = self.items.len();
        self.items.retain(|x| x.id != id);
        let removed = self.items.len() != before;
        let tombstone_added = self.tombstones.insert(id);
        if self.tombstones.len() > 2000 {
            self.tombstones.clear();
            self.tombstones.insert(id);
        }
        if removed || tombstone_added {
            self.save()?;
        }
        Ok(removed)
    }

    #[must_use]
    pub fn items(&self) -> &[DropItem] {
        &self.items
    }

    fn save(&self) -> Result<(), CoreError> {
        fs::create_dir_all(&self.root_dir)?;
        let target = self.root_dir.join("drop.json");
        let tmp = self.root_dir.join("drop.json.tmp");
        let payload = PersistedDrop {
            items: self.items.clone(),
            tombstones: self.tombstones.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&payload)?;
        fs::write(&tmp, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(tmp, target)?;
        Ok(())
    }
}
