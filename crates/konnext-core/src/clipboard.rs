use std::collections::VecDeque;

const MAX_HISTORY: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardEntry {
    pub seq: u64,
    pub blake3_hash: [u8; 32],
    pub text: String,
    pub from_remote: bool,
}

#[derive(Debug, Default)]
pub struct ClipboardTracker {
    next_seq: u64,
    last_hash: Option<[u8; 32]>,
    history: VecDeque<ClipboardEntry>,
}

impl ClipboardTracker {
    pub fn prepare_outbound_text(&mut self, text: &str) -> Option<(u64, [u8; 32], String)> {
        if text.is_empty() {
            return None;
        }
        let hash = *blake3::hash(text.as_bytes()).as_bytes();
        if self.last_hash == Some(hash) {
            return None;
        }
        self.next_seq += 1;
        self.last_hash = Some(hash);
        let entry = ClipboardEntry {
            seq: self.next_seq,
            blake3_hash: hash,
            text: text.to_string(),
            from_remote: false,
        };
        self.push_history(entry);
        Some((self.next_seq, hash, text.to_string()))
    }

    pub fn accept_inbound_text(&mut self, hash: [u8; 32], text: &str) -> bool {
        if self.last_hash == Some(hash) {
            return false;
        }
        self.next_seq += 1;
        self.last_hash = Some(hash);
        self.push_history(ClipboardEntry {
            seq: self.next_seq,
            blake3_hash: hash,
            text: text.to_string(),
            from_remote: true,
        });
        true
    }

    #[must_use]
    pub const fn history(&self) -> &VecDeque<ClipboardEntry> {
        &self.history
    }

    fn push_history(&mut self, entry: ClipboardEntry) {
        self.history.push_front(entry);
        while self.history.len() > MAX_HISTORY {
            self.history.pop_back();
        }
    }
}
