use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use konnext_proto::desktop_deep::{
    EdgeDragModifier, EdgeDragPayload, EdgeDragTransfer, MediaKeyAction, OverviewQuickAction,
    PeerBatteryStatus, TrackpadGesture,
};
use konnext_proto::message::{FileEntryMeta, KvmDatagram, ScreenEdge, StylusSample};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

pub const IDLE_GAMEPAD_AUTO_RELEASE_MS: u64 = 30_000;
const SHAKE_WINDOW_MS: u64 = 550;
const SHAKE_COOLDOWN_MS: u64 = 1_200;
const SHAKE_MIN_REVERSALS: usize = 4;
const SHAKE_MIN_STEP_PX: f32 = 12.0;
const SHAKE_MIN_TOTAL_TRAVEL_PX: f32 = 160.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShakeTrigger {
    FindPointer,
    OpenFileShelf,
}

#[derive(Debug, Clone)]
pub struct ShakeDetector {
    samples: VecDeque<(f32, f32, u64)>,
    last_trigger_ms: Option<u64>,
}

impl Default for ShakeDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl ShakeDetector {
    #[must_use]
    pub fn new() -> Self {
        Self {
            samples: VecDeque::new(),
            last_trigger_ms: None,
        }
    }

    pub fn reset(&mut self) {
        self.samples.clear();
    }

    pub fn observe(&mut self, x: f32, y: f32, timestamp_ms: u64) -> Option<ShakeTrigger> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        if let Some(last) = self.last_trigger_ms
            && timestamp_ms.saturating_sub(last) < SHAKE_COOLDOWN_MS
        {
            self.samples.push_back((x, y, timestamp_ms));
            self.prune(timestamp_ms);
            return None;
        }

        self.samples.push_back((x, y, timestamp_ms));
        self.prune(timestamp_ms);
        if self.is_shaking() {
            self.last_trigger_ms = Some(timestamp_ms);
            self.samples.clear();
            return Some(ShakeTrigger::FindPointer);
        }
        None
    }

    fn prune(&mut self, now_ms: u64) {
        while let Some(&(_, _, ts)) = self.samples.front() {
            if now_ms.saturating_sub(ts) > SHAKE_WINDOW_MS {
                self.samples.pop_front();
            } else {
                break;
            }
        }
    }

    fn is_shaking(&self) -> bool {
        if self.samples.len() < SHAKE_MIN_REVERSALS + 2 {
            return false;
        }
        let mut total_travel = 0.0_f32;
        let mut reversals_x = 0usize;
        let mut reversals_y = 0usize;
        let mut prev_dir_x: i8 = 0;
        let mut prev_dir_y: i8 = 0;

        let mut iter = self.samples.iter().copied();
        let Some((mut px, mut py, _)) = iter.next() else {
            return false;
        };
        for (nx, ny, _) in iter {
            let dx = nx - px;
            let dy = ny - py;
            total_travel += dx.hypot(dy);

            if dx.abs() >= SHAKE_MIN_STEP_PX {
                let dir = if dx > 0.0 { 1 } else { -1 };
                if prev_dir_x != 0 && dir != prev_dir_x {
                    reversals_x += 1;
                }
                prev_dir_x = dir;
                px = nx;
            }
            if dy.abs() >= SHAKE_MIN_STEP_PX {
                let dir = if dy > 0.0 { 1 } else { -1 };
                if prev_dir_y != 0 && dir != prev_dir_y {
                    reversals_y += 1;
                }
                prev_dir_y = dir;
                py = ny;
            }
        }

        total_travel >= SHAKE_MIN_TOTAL_TRAVEL_PX
            && reversals_x.max(reversals_y) >= SHAKE_MIN_REVERSALS
    }
}

#[derive(Debug, Default, Clone)]
pub struct ShakeToOpenShelfDetector {
    inner: ShakeDetector,
}

impl ShakeToOpenShelfDetector {
    pub fn observe(&mut self, x: f32, y: f32, timestamp_ms: u64, dragging_files: bool) -> bool {
        if !dragging_files {
            self.inner.reset();
            return false;
        }
        self.inner.observe(x, y, timestamp_ms) == Some(ShakeTrigger::FindPointer)
    }
}

#[must_use]
pub fn normalize_key_token(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "lctrl" | "rctrl" | "leftctrl" | "rightctrl" => "Ctrl".to_string(),
        "alt" | "option" | "opt" | "lalt" | "ralt" => "Alt".to_string(),
        "shift" | "lshift" | "rshift" => "Shift".to_string(),
        "cmd" | "command" | "super" | "meta" | "win" | "logo" => "Cmd".to_string(),
        "esc" | "escape" => "Esc".to_string(),
        "return" | "enter" => "Enter".to_string(),
        "space" | " " => "Space".to_string(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        _ => trimmed.to_string(),
    }
}

fn sort_key_tokens(tokens: &mut [String]) {
    fn rank(tok: &str) -> (u8, &str) {
        let r = match tok {
            "Ctrl" => 0,
            "Alt" => 1,
            "Shift" => 2,
            "Cmd" => 3,
            _ => 4,
        };
        (r, tok)
    }
    tokens.sort_by(|a, b| rank(a).cmp(&rank(b)));
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JumpChord {
    keys: Vec<String>,
}

impl JumpChord {
    pub fn new(keys: Vec<String>) -> Result<Self, CoreError> {
        let mut unique = BTreeSet::new();
        for k in keys {
            let norm = normalize_key_token(&k);
            if !norm.is_empty() {
                unique.insert(norm);
            }
        }
        let mut normalized: Vec<String> = unique.into_iter().collect();
        sort_key_tokens(&mut normalized);
        if !(2..=4).contains(&normalized.len()) {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "jump chord must contain 2 to 4 unique keys",
            )));
        }
        Ok(Self { keys: normalized })
    }

    pub fn parse(spec: &str) -> Result<Self, CoreError> {
        let parts: Vec<String> = spec.split('+').map(str::to_string).collect();
        Self::new(parts)
    }

    #[must_use]
    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    #[must_use]
    pub fn format_label(&self) -> String {
        self.keys.join("+")
    }

    #[must_use]
    pub fn matches<S: AsRef<str>>(&self, pressed: &[S]) -> bool {
        let mut set = BTreeSet::new();
        for p in pressed {
            let norm = normalize_key_token(p.as_ref());
            if !norm.is_empty() {
                set.insert(norm);
            }
        }
        if set.len() != self.keys.len() {
            return false;
        }
        self.keys.iter().all(|k| set.contains(k))
    }
}

#[derive(Debug, Default, Clone)]
pub struct JumpChordRecorder {
    target_device_id: Option<String>,
    captured: Vec<String>,
}

impl JumpChordRecorder {
    pub fn start(&mut self, device_id: impl Into<String>) {
        self.target_device_id = Some(device_id.into());
        self.captured.clear();
    }

    pub fn record_key(&mut self, raw_key: &str) {
        if self.target_device_id.is_none() || self.captured.len() >= 4 {
            return;
        }
        let norm = normalize_key_token(raw_key);
        if !norm.is_empty() && !self.captured.contains(&norm) {
            self.captured.push(norm);
            sort_key_tokens(&mut self.captured);
        }
    }

    pub fn finish(&mut self) -> Result<JumpChord, CoreError> {
        let keys = std::mem::take(&mut self.captured);
        self.target_device_id = None;
        JumpChord::new(keys)
    }

    pub fn cancel(&mut self) {
        self.target_device_id = None;
        self.captured.clear();
    }

    #[must_use]
    pub const fn is_recording(&self) -> bool {
        self.target_device_id.is_some()
    }

    #[must_use]
    pub fn target_device_id(&self) -> Option<&str> {
        self.target_device_id.as_deref()
    }

    #[must_use]
    pub fn current_keys(&self) -> &[String] {
        &self.captured
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmergencyReturnShortcut {
    chord: JumpChord,
}

impl Default for EmergencyReturnShortcut {
    fn default() -> Self {
        Self::parse("Ctrl+Alt+Cmd+Esc").expect("valid default emergency return shortcut")
    }
}

impl EmergencyReturnShortcut {
    pub fn parse(spec: &str) -> Result<Self, CoreError> {
        Ok(Self {
            chord: JumpChord::parse(spec)?,
        })
    }

    #[must_use]
    pub fn matches<S: AsRef<str>>(&self, pressed: &[S]) -> bool {
        self.chord.matches(pressed)
    }

    #[must_use]
    pub fn label(&self) -> String {
        self.chord.format_label()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EdgeDragSession {
    pub modifier: EdgeDragModifier,
    pub edge: ScreenEdge,
    pub offset_norm: f32,
}

impl EdgeDragSession {
    pub fn build_files_transfer(
        &self,
        transfer_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<EdgeDragTransfer, CoreError> {
        let mut files = Vec::new();
        for path in paths {
            let bytes = fs::read(path)?;
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| {
                    CoreError::Io(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid file name in edge drag",
                    ))
                })?
                .to_string();
            files.push(FileEntryMeta {
                relative_path: name,
                size: bytes.len() as u64,
                blake3_hash: *blake3::hash(&bytes).as_bytes(),
            });
        }
        let transfer = EdgeDragTransfer {
            edge: self.edge,
            offset_norm: self.offset_norm.clamp(0.0, 1.0),
            modifier: self.modifier,
            payload: EdgeDragPayload::Files { transfer_id, files },
        };
        transfer.validate()?;
        Ok(transfer)
    }

    pub fn build_window_transfer(
        &self,
        window_id: u64,
        target_monitor_id: u32,
    ) -> Result<EdgeDragTransfer, CoreError> {
        let transfer = EdgeDragTransfer {
            edge: self.edge,
            offset_norm: self.offset_norm.clamp(0.0, 1.0),
            modifier: self.modifier,
            payload: EdgeDragPayload::Window {
                window_id,
                target_monitor_id,
            },
        };
        transfer.validate()?;
        Ok(transfer)
    }
}

#[derive(Debug, Clone)]
pub struct GamepadIdleWatchdog {
    pub enabled: bool,
    pub timeout_ms: u64,
    last_active_ms: HashMap<u8, u64>,
}

impl Default for GamepadIdleWatchdog {
    fn default() -> Self {
        Self::new(true)
    }
}

impl GamepadIdleWatchdog {
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            timeout_ms: IDLE_GAMEPAD_AUTO_RELEASE_MS,
            last_active_ms: HashMap::new(),
        }
    }

    pub fn track_shared(&mut self, controller_id: u8, now_ms: u64) {
        self.last_active_ms.insert(controller_id, now_ms);
    }

    pub fn stop_tracking(&mut self, controller_id: u8) {
        self.last_active_ms.remove(&controller_id);
    }

    pub fn observe_datagram(&mut self, dgram: &KvmDatagram, now_ms: u64) {
        if let KvmDatagram::GamepadInput {
            controller_id,
            buttons_mask,
            lx,
            ly,
            rx,
            ry,
            lt,
            rt,
            ..
        } = *dgram
        {
            let non_neutral = buttons_mask != 0
                || lx.abs() > 1500
                || ly.abs() > 1500
                || rx.abs() > 1500
                || ry.abs() > 1500
                || lt > 12
                || rt > 12;
            if non_neutral || !self.last_active_ms.contains_key(&controller_id) {
                self.last_active_ms.insert(controller_id, now_ms);
            }
        }
    }

    pub fn poll_expired(&mut self, now_ms: u64) -> Vec<u8> {
        if !self.enabled {
            return Vec::new();
        }
        let mut expired = Vec::new();
        self.last_active_ms.retain(|&id, &mut last| {
            let timed_out = now_ms.saturating_sub(last) >= self.timeout_ms;
            if timed_out {
                expired.push(id);
            }
            !timed_out
        });
        expired.sort_unstable();
        expired
    }

    #[must_use]
    pub fn remaining_secs(&self, controller_id: u8, now_ms: u64) -> Option<u64> {
        if !self.enabled {
            return None;
        }
        let last = self.last_active_ms.get(&controller_id)?;
        let elapsed = now_ms.saturating_sub(*last);
        Some(self.timeout_ms.saturating_sub(elapsed).div_ceil(1000))
    }

    pub fn release_all(&mut self) -> Vec<u8> {
        let mut ids: Vec<u8> = self.last_active_ms.keys().copied().collect();
        ids.sort_unstable();
        self.last_active_ms.clear();
        ids
    }
}

// --- Clean Trait/Adapter Seams for Wave 3 Platform Integration ---

pub trait DeepActionDriver: Send + Sync {
    fn on_trackpad_gesture(&self, _gesture: TrackpadGesture) -> Result<(), CoreError> {
        Ok(())
    }

    fn on_media_key(&self, _action: MediaKeyAction) -> Result<(), CoreError> {
        Ok(())
    }

    fn on_stylus(&self, _sample: &StylusSample) -> Result<(), CoreError> {
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct DefaultDeepActionDriver;

impl DeepActionDriver for DefaultDeepActionDriver {}

pub trait HostControlDriver: Send + Sync {
    fn read_battery(&self) -> PeerBatteryStatus;
    fn execute_overview_action(&self, action: OverviewQuickAction) -> Result<(), CoreError>;
}

#[derive(Debug, Default)]
pub struct DefaultHostControlDriver;

impl HostControlDriver for DefaultHostControlDriver {
    fn read_battery(&self) -> PeerBatteryStatus {
        read_sysfs_battery().unwrap_or(PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        })
    }

    fn execute_overview_action(&self, action: OverviewQuickAction) -> Result<(), CoreError> {
        action.validate()?;
        tracing::info!(?action, "dispatched overview quick action on host seam");
        Ok(())
    }
}

fn read_sysfs_battery() -> Option<PeerBatteryStatus> {
    #[cfg(target_os = "linux")]
    {
        let dir = Path::new("/sys/class/power_supply");
        let entries = fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let p = entry.path();
            let kind = fs::read_to_string(p.join("type")).ok()?;
            if kind.trim() != "Battery" {
                continue;
            }
            let cap = fs::read_to_string(p.join("capacity"))
                .ok()
                .and_then(|s| s.trim().parse::<u8>().ok())?
                .min(100);
            let status = fs::read_to_string(p.join("status")).unwrap_or_default();
            let charging = matches!(status.trim(), "Charging" | "Full");
            return Some(PeerBatteryStatus {
                present: true,
                percent: cap,
                charging,
            });
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellHookStatus {
    pub enabled: bool,
    pub artifact_path: PathBuf,
    pub backend_label: String,
}

pub trait ShellHookDriver: Send + Sync {
    fn status(&self) -> ShellHookStatus;
    fn set_enabled(&self, enabled: bool) -> Result<ShellHookStatus, CoreError>;
}

#[derive(Debug, Clone)]
pub struct UserSpaceShellHookDriver {
    hook_dir: PathBuf,
}

impl UserSpaceShellHookDriver {
    #[must_use]
    pub fn new(hook_dir: PathBuf) -> Self {
        Self { hook_dir }
    }

    fn hook_file_path(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.hook_dir.join("SendWithKonnext.workflow.json")
        }
        #[cfg(target_os = "windows")]
        {
            self.hook_dir.join("SendWithKonnext.argv.json")
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            self.hook_dir.join("Send with Konnext")
        }
    }
}

impl ShellHookDriver for UserSpaceShellHookDriver {
    fn status(&self) -> ShellHookStatus {
        let artifact_path = self.hook_file_path();
        ShellHookStatus {
            enabled: artifact_path.exists(),
            artifact_path,
            backend_label: if cfg!(target_os = "macos") {
                "Finder Quick Action"
            } else if cfg!(target_os = "windows") {
                "Explorer Context Menu"
            } else {
                "Nautilus / Dolphin Context Hook"
            }
            .to_string(),
        }
    }

    fn set_enabled(&self, enabled: bool) -> Result<ShellHookStatus, CoreError> {
        let path = self.hook_file_path();
        if enabled {
            fs::create_dir_all(&self.hook_dir)?;
            let contents = "#!/usr/bin/env sh\nexec konnext --send -- \"$@\"\n";
            fs::write(&path, contents)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
            }
        } else if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(self.status())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshConfigStatus {
    pub installed: bool,
    pub config_path: PathBuf,
    pub host: Option<String>,
    pub port: Option<u16>,
}

pub trait SshConfigDriver: Send + Sync {
    fn status(&self) -> SshConfigStatus;
    fn install(
        &self,
        host: &str,
        port: u16,
        identity_file: Option<&Path>,
    ) -> Result<SshConfigStatus, CoreError>;
    fn remove(&self) -> Result<SshConfigStatus, CoreError>;
}

const SSH_BEGIN_MARKER: &str = "# BEGIN KONNEXT MANAGED BLOCK";
const SSH_END_MARKER: &str = "# END KONNEXT MANAGED BLOCK";

#[derive(Debug, Clone)]
pub struct UserSshConfigDriver {
    config_path: PathBuf,
}

impl UserSshConfigDriver {
    #[must_use]
    pub fn new(config_path: PathBuf) -> Self {
        Self { config_path }
    }

    #[must_use]
    pub fn default_user_config() -> Self {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        Self::new(home.join(".ssh").join("config"))
    }
}

fn validate_private_ssh_host(host: &str) -> Result<IpAddr, CoreError> {
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, ';' | '`' | '$' | '|'))
    {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid characters in ssh host",
        )));
    }
    let ip: IpAddr = host.parse().map_err(|_| {
        CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ssh konnext requires a valid private or loopback IP address",
        ))
    })?;
    let is_private_or_loopback = match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 64)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unique_local() || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    };
    if !is_private_or_loopback {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing non-private WAN IP in ssh konnext config",
        )));
    }
    Ok(ip)
}

fn strip_managed_ssh_block(raw: &str) -> String {
    let mut out = Vec::new();
    let mut skipping = false;
    for line in raw.lines() {
        if line.trim() == SSH_BEGIN_MARKER {
            skipping = true;
            continue;
        }
        if line.trim() == SSH_END_MARKER {
            skipping = false;
            continue;
        }
        if !skipping {
            out.push(line);
        }
    }
    let mut joined = out.join("\n");
    if !joined.is_empty() && !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

impl SshConfigDriver for UserSshConfigDriver {
    fn status(&self) -> SshConfigStatus {
        let Ok(raw) = fs::read_to_string(&self.config_path) else {
            return SshConfigStatus {
                installed: false,
                config_path: self.config_path.clone(),
                host: None,
                port: None,
            };
        };
        let mut inside = false;
        let mut host = None;
        let mut port = None;
        for line in raw.lines() {
            let t = line.trim();
            if t == SSH_BEGIN_MARKER {
                inside = true;
            } else if t == SSH_END_MARKER {
                break;
            } else if inside {
                if let Some(h) = t.strip_prefix("HostName ") {
                    host = Some(h.trim().to_string());
                } else if let Some(p) = t.strip_prefix("Port ") {
                    port = p.trim().parse::<u16>().ok();
                }
            }
        }
        SshConfigStatus {
            installed: inside && host.is_some() && port.is_some(),
            config_path: self.config_path.clone(),
            host,
            port,
        }
    }

    fn install(
        &self,
        host: &str,
        port: u16,
        identity_file: Option<&Path>,
    ) -> Result<SshConfigStatus, CoreError> {
        if port == 0 {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "ssh port must be non-zero",
            )));
        }
        let ip = validate_private_ssh_host(host)?;
        let identity_line = if let Some(id_path) = identity_file {
            let s = id_path.to_str().ok_or_else(|| {
                CoreError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "non-UTF8 identity file path",
                ))
            })?;
            if s.chars()
                .any(|c| c.is_control() || matches!(c, '\n' | '\r'))
            {
                return Err(CoreError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsafe characters in identity path",
                )));
            }
            #[cfg(unix)]
            if id_path.exists() {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = fs::metadata(id_path)?.permissions().mode() & 0o777;
                if mode & 0o077 != 0 {
                    return Err(CoreError::Io(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "IdentityFile must have 0600 permissions",
                    )));
                }
            }
            format!("    IdentityFile {s}\n")
        } else {
            String::new()
        };

        if let Some(parent) = self.config_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let existing = fs::read_to_string(&self.config_path).unwrap_or_default();
        let mut updated = strip_managed_ssh_block(&existing);
        let block = format!(
            "{SSH_BEGIN_MARKER}\nHost konnext\n    HostName {ip}\n    Port {port}\n    User konnext\n{identity_line}{SSH_END_MARKER}\n"
        );
        updated.push_str(&block);

        let tmp = self.config_path.with_extension("konnext.tmp");
        fs::write(&tmp, updated.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(tmp, &self.config_path)?;
        Ok(self.status())
    }

    fn remove(&self) -> Result<SshConfigStatus, CoreError> {
        if self.config_path.exists() {
            let existing = fs::read_to_string(&self.config_path)?;
            let updated = strip_managed_ssh_block(&existing);
            fs::write(&self.config_path, updated.as_bytes())?;
        }
        Ok(self.status())
    }
}
