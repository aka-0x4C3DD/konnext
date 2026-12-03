use std::collections::VecDeque;

use uuid::Uuid;

const MAX_ACTIVITY_ITEMS: usize = 250;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ActivityCategory {
    #[default]
    All,
    Clipboard,
    Notifications,
    Files,
    Drop,
    Security,
}

impl ActivityCategory {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Clipboard,
        Self::Notifications,
        Self::Files,
        Self::Drop,
        Self::Security,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Clipboard => "Clipboard",
            Self::Notifications => "Notifications",
            Self::Files => "Files",
            Self::Drop => "Drop",
            Self::Security => "Security",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityItem {
    pub id: Uuid,
    pub category: ActivityCategory,
    pub title: String,
    pub detail: String,
    pub copy_payload: Option<String>,
    pub timestamp_ms: u64,
}

#[derive(Debug, Default, Clone)]
pub struct ActivityTimeline {
    entries: VecDeque<ActivityItem>,
}

impl ActivityTimeline {
    pub fn push(&mut self, item: ActivityItem) {
        self.entries.push_front(item);
        while self.entries.len() > MAX_ACTIVITY_ITEMS {
            self.entries.pop_back();
        }
    }

    #[must_use]
    pub fn items(&self, filter: ActivityCategory) -> Vec<ActivityItem> {
        self.entries
            .iter()
            .filter(|item| filter == ActivityCategory::All || item.category == filter)
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}
