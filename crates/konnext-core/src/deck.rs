use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use konnext_net::error::NetError;
use konnext_net::wol_obs::ObsRequest;
use konnext_platform::error::PlatformError;
use konnext_platform::updater::{
    RootCertStore, fetch_github_api_json, fetch_github_api_json_against_endpoint,
    validate_public_https_ip,
};
use konnext_proto::error::ProtoError;
use konnext_proto::phase4::{
    DeckActionInvoke, DeckLayoutSpace, DeckPreset, DeckTelemetrySnapshot, DeckTileKind,
    DeckTileLook, DeckTileSpec, MAX_DECK_SPACES, MAX_DECK_TILES,
};
use konnext_proto::screen::{MAX_NAME_BYTES, MAX_TITLE_BYTES};
use serde::Deserialize;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum DeckError {
    #[error("deck space limit reached (max {max})")]
    SpaceLimitReached { max: usize },
    #[error("deck space {0} not found")]
    SpaceNotFound(Uuid),
    #[error("deck tile {0} not found")]
    TileNotFound(Uuid),
    #[error("deck tile limit reached in space (max {max})")]
    TileLimitReached { max: usize },
    #[error("invalid GitHub repository slug: {0}")]
    InvalidRepoSlug(String),
    #[error("blocked non-public IP address: {0}")]
    SsrfBlocked(IpAddr),
    #[error("invalid coding agent status payload: {0}")]
    InvalidAgentStatus(String),
    #[error("invalid GitHub Actions payload: {0}")]
    InvalidActionsPayload(String),
    #[error("invalid OBS action or scene: {0}")]
    InvalidObsAction(String),
    #[error("invalid deck parameter: {0}")]
    InvalidParam(String),
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
    #[error("network error: {0}")]
    Net(#[from] NetError),
    #[error("platform error: {0}")]
    Platform(#[from] PlatformError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodingAgentStatus {
    pub agent: String,
    pub state: String,
    pub task: Option<String>,
    pub active_tools: u32,
}

impl CodingAgentStatus {
    #[must_use]
    pub fn summary(&self) -> String {
        let base = match &self.task {
            Some(task) if !task.is_empty() => format!("{}: {} ({task})", self.agent, self.state),
            _ => format!("{}: {}", self.agent, self.state),
        };
        truncate_utf8(&base, MAX_TITLE_BYTES)
    }
}

#[derive(Debug, Deserialize)]
struct RawCodingAgentJson {
    #[serde(alias = "agent_name", alias = "name")]
    agent: Option<String>,
    #[serde(alias = "status")]
    state: Option<String>,
    #[serde(alias = "current_task")]
    task: Option<String>,
    #[serde(default)]
    active_tools: u32,
}

/// Parse local coding-agent status JSON cleanly and validate against control characters.
pub fn parse_coding_agent_status_json(raw: &str) -> Result<CodingAgentStatus, DeckError> {
    if raw.len() > 64 * 1024 {
        return Err(DeckError::InvalidAgentStatus("JSON exceeds 64 KiB".into()));
    }
    let parsed: RawCodingAgentJson = serde_json::from_str(raw)?;
    let agent = parsed
        .agent
        .ok_or_else(|| DeckError::InvalidAgentStatus("missing agent field".into()))?;
    let state = parsed
        .state
        .ok_or_else(|| DeckError::InvalidAgentStatus("missing state field".into()))?;
    validate_clean_text(&agent, MAX_NAME_BYTES, false, "agent")?;
    validate_clean_text(&state, MAX_NAME_BYTES, false, "state")?;
    if let Some(task) = &parsed.task {
        validate_clean_text(task, MAX_TITLE_BYTES, true, "task")?;
    }
    Ok(CodingAgentStatus {
        agent,
        state,
        task: parsed.task,
        active_tools: parsed.active_tools,
    })
}

/// Epoch-second usage quota countdown timer that clamps cleanly at `0` without underflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageQuotaTimer {
    pub provider: String,
    pub reset_at_epoch_secs: u64,
}

impl UsageQuotaTimer {
    pub fn new(provider: impl Into<String>, reset_at_epoch_secs: u64) -> Result<Self, DeckError> {
        let provider = provider.into();
        validate_clean_text(&provider, MAX_NAME_BYTES, false, "quota provider")?;
        Ok(Self {
            provider,
            reset_at_epoch_secs,
        })
    }

    pub fn from_remaining(
        provider: impl Into<String>,
        remaining_secs: u32,
        now_epoch_secs: u64,
    ) -> Result<Self, DeckError> {
        Self::new(
            provider,
            now_epoch_secs.saturating_add(u64::from(remaining_secs)),
        )
    }

    #[must_use]
    pub fn remaining_secs_at(&self, now_epoch_secs: u64) -> u32 {
        let rem = self.reset_at_epoch_secs.saturating_sub(now_epoch_secs);
        u32::try_from(rem).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub const fn is_expired_at(&self, now_epoch_secs: u64) -> bool {
        now_epoch_secs >= self.reset_at_epoch_secs
    }

    #[must_use]
    pub fn format_remaining_at(&self, now_epoch_secs: u64) -> String {
        let secs = self.remaining_secs_at(now_epoch_secs);
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        format!("{h:02}:{m:02}:{s:02}")
    }
}

/// Monotonic `Instant`-backed usage quota timer immune to wall-clock jumps or negative underflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonotonicQuotaTimer {
    pub provider: String,
    deadline: Instant,
}

impl MonotonicQuotaTimer {
    pub fn start(
        provider: impl Into<String>,
        duration: Duration,
        now: Instant,
    ) -> Result<Self, DeckError> {
        let provider = provider.into();
        validate_clean_text(&provider, MAX_NAME_BYTES, false, "quota provider")?;
        let deadline = now.checked_add(duration).unwrap_or(now);
        Ok(Self { provider, deadline })
    }

    #[must_use]
    pub fn remaining_secs_at(&self, now: Instant) -> u32 {
        let rem = self.deadline.saturating_duration_since(now).as_secs();
        u32::try_from(rem).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn is_expired_at(&self, now: Instant) -> bool {
        now >= self.deadline
    }
}

/// Validate a GitHub `owner/repo` slug strictly against path/query/control injection.
pub fn validate_github_repo_slug(slug: &str) -> Result<(&str, &str), DeckError> {
    if slug.is_empty()
        || slug.len() > MAX_NAME_BYTES
        || slug.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(DeckError::InvalidRepoSlug(slug.to_string()));
    }
    let Some((owner, repo)) = slug.split_once('/') else {
        return Err(DeckError::InvalidRepoSlug(slug.to_string()));
    };
    if repo.contains('/') {
        return Err(DeckError::InvalidRepoSlug(slug.to_string()));
    }

    let valid_owner = (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let valid_repo = (1..=100).contains(&repo.len())
        && repo != "."
        && repo != ".."
        && !repo.contains("..")
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));

    if !valid_owner || !valid_repo {
        return Err(DeckError::InvalidRepoSlug(slug.to_string()));
    }
    Ok((owner, repo))
}

/// Enforce non-SSRF IP validation for `api.github.com` lookups.
pub fn check_github_api_ip(ip: IpAddr) -> Result<(), DeckError> {
    validate_public_https_ip(ip).map_err(|_| DeckError::SsrfBlocked(ip))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubActionsCiStatus {
    pub workflow_name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub head_branch: Option<String>,
    pub run_number: Option<u64>,
    pub html_url: Option<String>,
}

impl GithubActionsCiStatus {
    #[must_use]
    pub fn compact_label(&self) -> &str {
        if let Some(conc) = self.conclusion.as_deref()
            && !conc.is_empty()
        {
            return conc;
        }
        if self.status.is_empty() {
            "none"
        } else {
            &self.status
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawActionsRunsResponse {
    workflow_runs: Vec<RawWorkflowRun>,
}

#[derive(Debug, Deserialize)]
struct RawWorkflowRun {
    name: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    head_branch: Option<String>,
    run_number: Option<u64>,
    html_url: Option<String>,
}

/// Parse GitHub Actions `/repos/{owner}/{repo}/actions/runs` JSON payload.
pub fn parse_github_actions_runs_json(raw: &str) -> Result<GithubActionsCiStatus, DeckError> {
    if raw.len() > 1024 * 1024 {
        return Err(DeckError::InvalidActionsPayload(
            "Actions JSON exceeds 1 MiB".into(),
        ));
    }
    let parsed: RawActionsRunsResponse = serde_json::from_str(raw)?;
    let Some(run) = parsed.workflow_runs.into_iter().next() else {
        return Ok(GithubActionsCiStatus {
            workflow_name: "Actions".into(),
            status: "none".into(),
            conclusion: None,
            head_branch: None,
            run_number: None,
            html_url: None,
        });
    };

    let workflow_name = run.name.unwrap_or_else(|| "Workflow".into());
    let status = run.status.unwrap_or_else(|| "unknown".into());
    validate_clean_text(&workflow_name, MAX_NAME_BYTES, false, "workflow name")?;
    validate_clean_text(&status, MAX_NAME_BYTES, false, "workflow status")?;
    if let Some(conc) = &run.conclusion {
        validate_clean_text(conc, MAX_NAME_BYTES, true, "workflow conclusion")?;
    }
    if let Some(branch) = &run.head_branch {
        validate_clean_text(branch, MAX_NAME_BYTES, true, "head branch")?;
    }
    if let Some(url) = &run.html_url {
        validate_clean_text(url, MAX_TITLE_BYTES * 4, true, "html_url")?;
    }

    Ok(GithubActionsCiStatus {
        workflow_name,
        status,
        conclusion: run.conclusion,
        head_branch: run.head_branch,
        run_number: run.run_number,
        html_url: run.html_url,
    })
}

/// Fetch live GitHub Actions workflow run status for `owner/repo` over TLS 1.3
/// using `tokio-rustls` + `rustls-native-certs` and SSRF checks.
pub async fn fetch_github_actions_status(
    repo_slug: &str,
) -> Result<GithubActionsCiStatus, DeckError> {
    let (owner, repo) = validate_github_repo_slug(repo_slug)?;
    let path = format!("/repos/{owner}/{repo}/actions/runs?per_page=1");
    let raw = fetch_github_api_json(&path).await?;
    parse_github_actions_runs_json(&raw)
}

/// Fetch GitHub Actions status from an explicit TLS 1.3 endpoint (for loopback TLS tests).
pub async fn fetch_github_actions_status_against_endpoint(
    host: &str,
    addr: SocketAddr,
    roots: RootCertStore,
    repo_slug: &str,
) -> Result<GithubActionsCiStatus, DeckError> {
    let (owner, repo) = validate_github_repo_slug(repo_slug)?;
    let path = format!("/repos/{owner}/{repo}/actions/runs?per_page=1");
    let raw = fetch_github_api_json_against_endpoint(host, addr, roots, &path).await?;
    parse_github_actions_runs_json(&raw)
}

/// Convert a Deck `ObsControl` tile string into a typed `ObsRequest`.
pub fn build_obs_request_from_deck_action(scene_or_action: &str) -> Result<ObsRequest, DeckError> {
    if scene_or_action.is_empty()
        || scene_or_action.len() > MAX_NAME_BYTES
        || scene_or_action.chars().any(char::is_control)
    {
        return Err(DeckError::InvalidObsAction(
            "action empty, oversized, or contains control characters".into(),
        ));
    }
    let trimmed = scene_or_action.trim();
    if trimmed.eq_ignore_ascii_case("toggle_stream") || trimmed.eq_ignore_ascii_case("togglestream")
    {
        return Ok(ObsRequest::ToggleStream);
    }
    if trimmed.eq_ignore_ascii_case("toggle_record") || trimmed.eq_ignore_ascii_case("togglerecord")
    {
        return Ok(ObsRequest::ToggleRecord);
    }
    if trimmed.eq_ignore_ascii_case("status")
        || trimmed.eq_ignore_ascii_case("stream_status")
        || trimmed.eq_ignore_ascii_case("getstreamstatus")
    {
        return Ok(ObsRequest::GetStreamStatus);
    }
    let scene = trimmed.strip_prefix("scene:").unwrap_or(trimmed).trim();
    if scene.is_empty() {
        return Err(DeckError::InvalidObsAction("empty OBS scene name".into()));
    }
    Ok(ObsRequest::SetCurrentProgramScene {
        scene_name: scene.to_string(),
    })
}

/// Core state manager for `Deck` presets, look customization, layout spaces,
/// and `v3.3` live telemetry & actions.
#[derive(Debug, Clone)]
pub struct DeckManager {
    active_preset: DeckPreset,
    look: DeckTileLook,
    spaces: Vec<DeckLayoutSpace>,
    agent_status: Option<CodingAgentStatus>,
    quota_timers: BTreeMap<String, UsageQuotaTimer>,
    ci_status: Option<GithubActionsCiStatus>,
    obs_connected: bool,
    obs_streaming: bool,
    obs_recording: bool,
    obs_scene: Option<String>,
    brightness_percent: u8,
    master_volume_percent: u8,
    mixer_channels: BTreeMap<String, u8>,
}

impl Default for DeckManager {
    fn default() -> Self {
        Self::new()
    }
}

impl DeckManager {
    #[must_use]
    pub fn new() -> Self {
        let look = DeckTileLook::default();
        let spaces = vec![
            build_default_space(DeckPreset::Media, &look),
            build_default_space(DeckPreset::Dev, &look),
            build_default_space(DeckPreset::Gaming, &look),
            build_default_space(DeckPreset::Streaming, &look),
        ];
        Self {
            active_preset: DeckPreset::Media,
            look,
            spaces,
            agent_status: None,
            quota_timers: BTreeMap::new(),
            ci_status: None,
            obs_connected: false,
            obs_streaming: false,
            obs_recording: false,
            obs_scene: None,
            brightness_percent: 80,
            master_volume_percent: 70,
            mixer_channels: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn active_preset(&self) -> DeckPreset {
        self.active_preset
    }

    pub fn select_preset(&mut self, preset: DeckPreset) {
        self.active_preset = preset;
    }

    #[must_use]
    pub const fn look(&self) -> &DeckTileLook {
        &self.look
    }

    pub fn set_look(&mut self, look: DeckTileLook) -> Result<(), DeckError> {
        look.validate()?;
        for space in &mut self.spaces {
            for tile in &mut space.tiles {
                tile.look = look.clone();
            }
        }
        self.look = look;
        Ok(())
    }

    #[must_use]
    pub fn spaces(&self) -> &[DeckLayoutSpace] {
        &self.spaces
    }

    #[must_use]
    pub fn active_space(&self) -> Option<&DeckLayoutSpace> {
        self.spaces
            .iter()
            .find(|s| s.preset == self.active_preset)
            .or_else(|| self.spaces.first())
    }

    pub fn add_space(&mut self, space: DeckLayoutSpace) -> Result<(), DeckError> {
        space.validate()?;
        if self.spaces.len() >= MAX_DECK_SPACES {
            return Err(DeckError::SpaceLimitReached {
                max: MAX_DECK_SPACES,
            });
        }
        self.spaces.push(space);
        Ok(())
    }

    pub fn remove_space(&mut self, space_id: Uuid) -> bool {
        let before = self.spaces.len();
        self.spaces.retain(|s| s.space_id != space_id);
        self.spaces.len() < before
    }

    pub fn upsert_tile(&mut self, space_id: Uuid, tile: DeckTileSpec) -> Result<(), DeckError> {
        tile.validate()?;
        let Some(space) = self.spaces.iter_mut().find(|s| s.space_id == space_id) else {
            return Err(DeckError::SpaceNotFound(space_id));
        };
        if let Some(existing) = space.tiles.iter_mut().find(|t| t.tile_id == tile.tile_id) {
            *existing = tile;
            return Ok(());
        }
        if space.tiles.len() >= MAX_DECK_TILES {
            return Err(DeckError::TileLimitReached {
                max: MAX_DECK_TILES,
            });
        }
        space.tiles.push(tile);
        Ok(())
    }

    pub fn invoke_tile(&mut self, tile_id: Uuid) -> Result<DeckActionInvoke, DeckError> {
        let tile = self
            .spaces
            .iter()
            .flat_map(|s| s.tiles.iter())
            .find(|t| t.tile_id == tile_id)
            .cloned()
            .ok_or(DeckError::TileNotFound(tile_id))?;

        let invoke = DeckActionInvoke {
            tile_id: tile.tile_id,
            preset: tile.preset,
            kind: tile.kind.clone(),
        };
        invoke.validate()?;

        match &invoke.kind {
            DeckTileKind::BrightnessPercent { percent } => self.set_brightness(*percent)?,
            DeckTileKind::MixerVolume { app_id, percent } => {
                self.set_mixer_channel(app_id, *percent)?;
            }
            DeckTileKind::WindowLayoutSpace { .. } => self.select_preset(invoke.preset),
            _ => {}
        }
        Ok(invoke)
    }

    pub fn set_brightness(&mut self, percent: u8) -> Result<(), DeckError> {
        if percent > 100 {
            return Err(DeckError::InvalidParam(format!(
                "brightness {percent}% exceeds 100%"
            )));
        }
        self.brightness_percent = percent;
        Ok(())
    }

    #[must_use]
    pub const fn brightness_percent(&self) -> u8 {
        self.brightness_percent
    }

    pub fn set_mixer_channel(&mut self, app_id: &str, percent: u8) -> Result<(), DeckError> {
        validate_clean_text(app_id, MAX_NAME_BYTES, false, "mixer app_id")?;
        if percent > 100 {
            return Err(DeckError::InvalidParam(format!(
                "mixer volume {percent}% exceeds 100%"
            )));
        }
        if app_id.eq_ignore_ascii_case("master") {
            self.master_volume_percent = percent;
        } else {
            self.mixer_channels.insert(app_id.to_string(), percent);
        }
        Ok(())
    }

    #[must_use]
    pub fn mixer_channel(&self, app_id: &str) -> Option<u8> {
        if app_id.eq_ignore_ascii_case("master") {
            Some(self.master_volume_percent)
        } else {
            self.mixer_channels.get(app_id).copied()
        }
    }

    #[must_use]
    pub const fn master_volume_percent(&self) -> u8 {
        self.master_volume_percent
    }

    pub fn set_agent_status(&mut self, status: CodingAgentStatus) {
        self.agent_status = Some(status);
    }

    pub fn upsert_quota_timer(&mut self, timer: UsageQuotaTimer) {
        self.quota_timers.insert(timer.provider.clone(), timer);
    }

    pub fn set_ci_status(&mut self, status: GithubActionsCiStatus) {
        self.ci_status = Some(status);
    }

    pub fn set_obs_state(
        &mut self,
        connected: bool,
        streaming: bool,
        recording: bool,
        scene: Option<String>,
    ) {
        self.obs_connected = connected;
        self.obs_streaming = streaming;
        self.obs_recording = recording;
        self.obs_scene = scene;
    }

    #[must_use]
    pub const fn obs_state(&self) -> (bool, bool, bool) {
        (self.obs_connected, self.obs_streaming, self.obs_recording)
    }

    #[must_use]
    pub fn telemetry_snapshot(&self, now_epoch_secs: u64) -> DeckTelemetrySnapshot {
        let agent_status = self
            .agent_status
            .as_ref()
            .map_or_else(|| "idle".to_string(), CodingAgentStatus::summary);
        let quota_remaining_secs = self
            .quota_timers
            .values()
            .map(|t| t.remaining_secs_at(now_epoch_secs))
            .min();
        let ci_status = self
            .ci_status
            .as_ref()
            .map_or_else(|| "idle".to_string(), |c| c.compact_label().to_string());

        DeckTelemetrySnapshot {
            preset: self.active_preset,
            agent_status,
            quota_remaining_secs,
            ci_status: truncate_utf8(&ci_status, MAX_NAME_BYTES),
            obs_connected: self.obs_connected,
            obs_streaming: self.obs_streaming,
            brightness_percent: self.brightness_percent,
            master_volume_percent: self.master_volume_percent,
        }
    }
}

fn build_default_space(preset: DeckPreset, look: &DeckTileLook) -> DeckLayoutSpace {
    let (name, specs) = default_preset_specs(preset);
    let tiles = specs
        .into_iter()
        .enumerate()
        .map(|(idx, (label, kind))| {
            let col = u8::try_from(idx).unwrap_or(0);
            make_tile(label, preset, kind, 0, col, look)
        })
        .collect();

    DeckLayoutSpace {
        space_id: Uuid::new_v4(),
        name: name.into(),
        preset,
        tiles,
    }
}

fn default_preset_specs(preset: DeckPreset) -> (&'static str, Vec<(&'static str, DeckTileKind)>) {
    match preset {
        DeckPreset::Media => ("Media Controls", default_media_tiles()),
        DeckPreset::Dev => ("Developer Workspace", default_dev_tiles()),
        DeckPreset::Gaming => ("Gaming Desk", default_gaming_tiles()),
        DeckPreset::Streaming => ("Streaming Studio", default_streaming_tiles()),
    }
}

fn default_media_tiles() -> Vec<(&'static str, DeckTileKind)> {
    vec![
        (
            "Play / Pause",
            DeckTileKind::MediaControl {
                action: "play_pause".into(),
            },
        ),
        (
            "Master 70%",
            DeckTileKind::MixerVolume {
                app_id: "master".into(),
                percent: 70,
            },
        ),
        (
            "Brightness 80%",
            DeckTileKind::BrightnessPercent { percent: 80 },
        ),
    ]
}

fn default_dev_tiles() -> Vec<(&'static str, DeckTileKind)> {
    vec![
        (
            "Coding Agent",
            DeckTileKind::CodingAgentStatus {
                agent_name: "Claude Code".into(),
            },
        ),
        (
            "Quota Reset",
            DeckTileKind::UsageQuotaTimer {
                provider: "Anthropic".into(),
            },
        ),
        (
            "Konnext CI",
            DeckTileKind::GithubActionsStatus {
                repo_slug: "aka-0x4C3DD/konnext".into(),
            },
        ),
    ]
}

fn default_gaming_tiles() -> Vec<(&'static str, DeckTileKind)> {
    vec![
        (
            "Game Audio 85%",
            DeckTileKind::MixerVolume {
                app_id: "game".into(),
                percent: 85,
            },
        ),
        (
            "Display 100%",
            DeckTileKind::BrightnessPercent { percent: 100 },
        ),
        (
            "Launch Overlay",
            DeckTileKind::LaunchApp {
                command_id: "steam".into(),
            },
        ),
    ]
}

fn default_streaming_tiles() -> Vec<(&'static str, DeckTileKind)> {
    vec![
        (
            "Toggle Stream",
            DeckTileKind::ObsControl {
                scene_or_action: "ToggleStream".into(),
            },
        ),
        (
            "Toggle Record",
            DeckTileKind::ObsControl {
                scene_or_action: "ToggleRecord".into(),
            },
        ),
        (
            "Main Scene",
            DeckTileKind::ObsControl {
                scene_or_action: "scene:Main Scene".into(),
            },
        ),
    ]
}

fn make_tile(
    label: &str,
    preset: DeckPreset,
    kind: DeckTileKind,
    row: u8,
    col: u8,
    look: &DeckTileLook,
) -> DeckTileSpec {
    DeckTileSpec {
        tile_id: Uuid::new_v4(),
        label: label.into(),
        preset,
        kind,
        row,
        col,
        look: look.clone(),
    }
}

fn validate_clean_text(
    s: &str,
    max_len: usize,
    allow_empty: bool,
    field: &str,
) -> Result<(), DeckError> {
    if (!allow_empty && s.is_empty()) || s.len() > max_len || s.chars().any(char::is_control) {
        return Err(DeckError::InvalidParam(format!(
            "{field} empty, oversized, or contains control characters"
        )));
    }
    Ok(())
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}
