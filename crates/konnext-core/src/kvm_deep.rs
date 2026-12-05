use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

use konnext_platform::audio_media::{control_now_playing, list_now_playing};
use konnext_platform::battery_power::{execute_overview_action, probe_battery_status};
use konnext_platform::display_kvm::{KvmInjector, connect_default_injector, enumerate_monitors};
use konnext_platform::shell_hooks::{
    ShellHookPaths, are_user_hooks_installed_at, install_current_os_hook, install_user_hooks_at,
    is_current_os_hook_installed, remove_current_os_hook, remove_user_hooks_at,
};
use konnext_platform::ssh_config::{
    SshHostConfig, default_ssh_config_path, remove_ssh_config, upsert_ssh_config,
};
use konnext_platform::stylus::{StylusInjector, TabletBounds, connect_default_stylus_injector};
use konnext_proto::desktop_deep::{
    EdgeDragModifier, EdgeDragPayload, EdgeDragTransfer, MediaKeyAction, OverviewQuickAction,
    PeerBatteryStatus, TrackpadGesture,
};
use konnext_proto::media::{MprisAction, MprisControlCommand};
use konnext_proto::message::{
    FileEntryMeta, KvmDatagram, KvmReliableEvent, ScreenEdge, StylusSample,
};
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

// --- Real OS Driver Adapters ---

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

    fn revoke_or_disconnect_stylus(&self) {}
}

pub struct DefaultDeepActionDriver {
    stylus_injector: Mutex<Option<Box<dyn StylusInjector>>>,
    kvm_injector: Mutex<Option<Box<dyn KvmInjector>>>,
    volume_pct: AtomicU8,
}

impl Default for DefaultDeepActionDriver {
    fn default() -> Self {
        Self {
            stylus_injector: Mutex::new(None),
            kvm_injector: Mutex::new(None),
            volume_pct: AtomicU8::new(50),
        }
    }
}

impl std::fmt::Debug for DefaultDeepActionDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DefaultDeepActionDriver")
            .field("volume_pct", &self.volume_pct.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl DefaultDeepActionDriver {
    fn with_kvm_injector(&self, f: impl FnOnce(&dyn KvmInjector) -> Result<(), CoreError>) {
        let mut guard = self
            .kvm_injector
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            match connect_default_injector() {
                Ok(inj) => *guard = Some(inj),
                Err(err) => {
                    tracing::debug!("KVM injector unavailable for deep action: {err}");
                    return;
                }
            }
        }
        if let Some(inj) = guard.as_deref()
            && let Err(err) = f(inj)
        {
            tracing::debug!("KVM deep action injection error: {err}");
            *guard = None;
        }
    }
}

fn send_combo(inj: &dyn KvmInjector, mods: &[u32], key: u32) -> Result<(), CoreError> {
    for &m in mods {
        inj.inject_reliable(&KvmReliableEvent::Key {
            scancode: m,
            pressed: true,
            modifiers: 0,
        })?;
    }
    inj.inject_reliable(&KvmReliableEvent::Key {
        scancode: key,
        pressed: true,
        modifiers: 0,
    })?;
    inj.inject_reliable(&KvmReliableEvent::Key {
        scancode: key,
        pressed: false,
        modifiers: 0,
    })?;
    for &m in mods.iter().rev() {
        inj.inject_reliable(&KvmReliableEvent::Key {
            scancode: m,
            pressed: false,
            modifiers: 0,
        })?;
    }
    Ok(())
}

impl DeepActionDriver for DefaultDeepActionDriver {
    fn on_trackpad_gesture(&self, gesture: TrackpadGesture) -> Result<(), CoreError> {
        gesture.validate()?;
        self.with_kvm_injector(|inj| match gesture {
            TrackpadGesture::ShowDesktop => send_combo(inj, &[125], 32), // Super+D
            TrackpadGesture::SwipeLeft => send_combo(inj, &[29, 56], 105), // Ctrl+Alt+Left
            TrackpadGesture::SwipeRight => send_combo(inj, &[29, 56], 106), // Ctrl+Alt+Right
            TrackpadGesture::SwipeUp => send_combo(inj, &[29, 56], 103), // Ctrl+Alt+Up
            TrackpadGesture::SwipeDown => send_combo(inj, &[29, 56], 108), // Ctrl+Alt+Down
            TrackpadGesture::PinchZoom { scale_delta_milli } => {
                let dy = f32::from(scale_delta_milli) / 250.0;
                inj.inject_reliable(&KvmReliableEvent::Key {
                    scancode: 29,
                    pressed: true,
                    modifiers: 0,
                })?;
                let res = inj.inject_reliable(&KvmReliableEvent::Wheel { dx: 0.0, dy });
                let _ = inj.inject_reliable(&KvmReliableEvent::Key {
                    scancode: 29,
                    pressed: false,
                    modifiers: 0,
                });
                res.map_err(CoreError::from)
            }
        });
        Ok(())
    }

    fn on_media_key(&self, action: MediaKeyAction) -> Result<(), CoreError> {
        match action {
            MediaKeyAction::PlayPause => {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async {
                        if let Ok(players) = list_now_playing().await
                            && let Some(first) = players.first()
                        {
                            let _ = control_now_playing(&MprisControlCommand {
                                player_id: first.player_id.clone(),
                                action: MprisAction::PlayPause,
                            })
                            .await;
                        }
                    });
                }
                self.with_kvm_injector(|inj| send_combo(inj, &[], 164)); // KEY_PLAYPAUSE
            }
            MediaKeyAction::Mute => {
                let _ = execute_overview_action(OverviewQuickAction::SetMasterVolume(0));
            }
            MediaKeyAction::VolumeUp => {
                let next = self
                    .volume_pct
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                        Some(v.saturating_add(5).min(100))
                    })
                    .unwrap_or(50)
                    .saturating_add(5)
                    .min(100);
                let _ = execute_overview_action(OverviewQuickAction::SetMasterVolume(next));
            }
            MediaKeyAction::VolumeDown => {
                let next = self
                    .volume_pct
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                        Some(v.saturating_sub(5))
                    })
                    .unwrap_or(50)
                    .saturating_sub(5);
                let _ = execute_overview_action(OverviewQuickAction::SetMasterVolume(next));
            }
            MediaKeyAction::BrightnessUp => {
                self.with_kvm_injector(|inj| send_combo(inj, &[], 225)); // KEY_BRIGHTNESSUP
            }
            MediaKeyAction::BrightnessDown => {
                self.with_kvm_injector(|inj| send_combo(inj, &[], 224)); // KEY_BRIGHTNESSDOWN
            }
        }
        Ok(())
    }

    fn on_stylus(&self, sample: &StylusSample) -> Result<(), CoreError> {
        sample.validate()?;
        let mut guard = self
            .stylus_injector
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            let bounds = TabletBounds::from_monitors(&enumerate_monitors(), None);
            match connect_default_stylus_injector(bounds) {
                Ok(inj) => *guard = Some(inj),
                Err(err) => {
                    tracing::debug!("stylus OS injector unavailable: {err}");
                    return Ok(());
                }
            }
        }
        if let Some(inj) = guard.as_mut()
            && let Err(err) = inj.inject_sample(sample)
        {
            tracing::debug!("stylus sample injection failed: {err}");
            *guard = None;
        }
        Ok(())
    }

    fn revoke_or_disconnect_stylus(&self) {
        let mut guard = self
            .stylus_injector
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = None;
    }
}

pub trait HostControlDriver: Send + Sync {
    fn read_battery(&self) -> PeerBatteryStatus;
    fn execute_overview_action(&self, action: OverviewQuickAction) -> Result<(), CoreError>;
}

#[derive(Debug, Default)]
pub struct DefaultHostControlDriver;

impl HostControlDriver for DefaultHostControlDriver {
    fn read_battery(&self) -> PeerBatteryStatus {
        probe_battery_status()
    }

    fn execute_overview_action(&self, action: OverviewQuickAction) -> Result<(), CoreError> {
        execute_overview_action(action).map_err(CoreError::from)
    }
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
            } else if cfg!(any(target_os = "android", target_os = "ios")) {
                "Mobile Share Sheet"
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

#[derive(Debug, Clone)]
enum HookMode {
    CurrentUser,
    Sandboxed(PathBuf),
}

/// Real cross-OS `"Send with Konnext"` user-space shell hook driver backed by
/// [`konnext_platform::shell_hooks`] (Dolphin `.desktop`, Nautilus `0700`, macOS Finder
/// `.workflow`, and Windows Explorer `HKCU\Software\Classes\*\shell\KonnextSend`).
#[derive(Debug, Clone)]
pub struct PlatformShellHookDriver {
    exe_path: PathBuf,
    mode: HookMode,
}

impl PlatformShellHookDriver {
    #[must_use]
    pub fn current_user(exe_path: PathBuf) -> Self {
        Self {
            exe_path,
            mode: HookMode::CurrentUser,
        }
    }

    #[must_use]
    pub fn sandboxed(root: PathBuf, exe_path: PathBuf) -> Self {
        Self {
            exe_path,
            mode: HookMode::Sandboxed(root),
        }
    }

    fn backend_label() -> String {
        if cfg!(target_os = "macos") {
            "Finder Quick Action"
        } else if cfg!(target_os = "windows") {
            "Explorer Context Menu"
        } else if cfg!(any(target_os = "android", target_os = "ios")) {
            "Mobile Share Sheet"
        } else {
            "Dolphin + Nautilus Context Hook"
        }
        .to_string()
    }

    fn artifact_path(&self) -> PathBuf {
        match &self.mode {
            HookMode::Sandboxed(root) => {
                let paths = ShellHookPaths::in_root(root);
                #[cfg(target_os = "macos")]
                {
                    paths.macos_workflow_dir
                }
                #[cfg(not(target_os = "macos"))]
                {
                    paths.kde_service_menu_file
                }
            }
            HookMode::CurrentUser => {
                if let Ok(paths) = ShellHookPaths::for_current_user() {
                    #[cfg(target_os = "macos")]
                    {
                        paths.macos_workflow_dir
                    }
                    #[cfg(target_os = "windows")]
                    {
                        let _ = paths;
                        PathBuf::from(r"HKCU\Software\Classes\*\shell\KonnextSend\command")
                    }
                    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                    {
                        paths.kde_service_menu_file
                    }
                } else {
                    PathBuf::from("Send with Konnext")
                }
            }
        }
    }
}

impl ShellHookDriver for PlatformShellHookDriver {
    fn status(&self) -> ShellHookStatus {
        let enabled = match &self.mode {
            HookMode::CurrentUser => is_current_os_hook_installed(),
            HookMode::Sandboxed(root) => {
                are_user_hooks_installed_at(&ShellHookPaths::in_root(root))
            }
        };
        ShellHookStatus {
            enabled,
            artifact_path: self.artifact_path(),
            backend_label: Self::backend_label(),
        }
    }

    fn set_enabled(&self, enabled: bool) -> Result<ShellHookStatus, CoreError> {
        match &self.mode {
            HookMode::CurrentUser => {
                if enabled {
                    install_current_os_hook(&self.exe_path)?;
                } else {
                    remove_current_os_hook()?;
                }
            }
            HookMode::Sandboxed(root) => {
                let paths = ShellHookPaths::in_root(root);
                if enabled {
                    install_user_hooks_at(&self.exe_path, &paths)?;
                } else {
                    remove_user_hooks_at(&paths)?;
                }
            }
        }
        Ok(self.status())
    }
}

/// Managed `~/.ssh/config` `Host konnext` block driver backed by [`konnext_platform::ssh_config`].
#[derive(Debug, Clone)]
pub struct PlatformSshConfigDriver {
    config_path: PathBuf,
}

impl PlatformSshConfigDriver {
    #[must_use]
    pub fn new(config_path: PathBuf) -> Self {
        Self { config_path }
    }

    #[must_use]
    pub fn default_user_config() -> Self {
        let path = default_ssh_config_path()
            .unwrap_or_else(|_| UserSshConfigDriver::default_user_config().config_path);
        Self::new(path)
    }
}

impl SshConfigDriver for PlatformSshConfigDriver {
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
            if t == "# >>> konnext managed ssh block" {
                inside = true;
            } else if t == "# <<< konnext managed ssh block" {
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
        let host_ip = validate_private_ssh_host(host)?;
        upsert_ssh_config(
            &self.config_path,
            &SshHostConfig {
                host_alias: "konnext".to_string(),
                host_ip,
                port,
                user: "konnext".to_string(),
                identity_file: identity_file.map(Path::to_path_buf),
                allow_tailscale_cgnat: true,
            },
        )?;
        Ok(self.status())
    }

    fn remove(&self) -> Result<SshConfigStatus, CoreError> {
        let _ = remove_ssh_config(&self.config_path)?;
        Ok(self.status())
    }
}
