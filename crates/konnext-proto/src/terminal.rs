use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ProtoError;
use crate::screen::check;

/// Terminal bytes per `PtyInput`/`PtyOutput` message.
pub const MAX_PTY_CHUNK_BYTES: usize = 32 * 1024;
pub const MAX_PTY_DIMENSION: u16 = 1000;
pub const MAX_PTY_REASON_BYTES: usize = 256;

/// The host chooses the shell; a peer can never name an executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyOpenRequest {
    pub session_id: Uuid,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyOpenDecision {
    pub session_id: Uuid,
    pub accepted: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyOutput {
    pub session_id: Uuid,
    pub seq: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyInput {
    pub session_id: Uuid,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyResize {
    pub session_id: Uuid,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyClosed {
    pub session_id: Uuid,
    pub exit_code: Option<i32>,
}

fn dims_ok(cols: u16, rows: u16) -> bool {
    (1..=MAX_PTY_DIMENSION).contains(&cols) && (1..=MAX_PTY_DIMENSION).contains(&rows)
}

impl PtyOpenRequest {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(dims_ok(self.cols, self.rows), "pty size out of range")
    }
}

impl PtyOpenDecision {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.reason
                .as_ref()
                .is_none_or(|r| r.len() <= MAX_PTY_REASON_BYTES),
            "pty decision reason too long",
        )
    }
}

impl PtyOutput {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.data.len() <= MAX_PTY_CHUNK_BYTES,
            "pty output exceeds MAX_PTY_CHUNK_BYTES",
        )
    }
}

impl PtyInput {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.data.len() <= MAX_PTY_CHUNK_BYTES,
            "pty input exceeds MAX_PTY_CHUNK_BYTES",
        )
    }
}

impl PtyResize {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(dims_ok(self.cols, self.rows), "pty size out of range")
    }
}
