//! `ReZume` handoff coordinator: validates `http`/`https` URLs (`https` recommended,
//! rejecting `javascript:`/`file:`/`data:` URIs) and sandboxed `doc_path`s, tracks pending
//! Preview offers and Window Chooser entries, and coordinates TLS-WebDAV Live Edit sessions.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use konnext_net::error::NetError;
use konnext_net::live_edit_dav::{
    LiveEditDavClient, LiveEditDavConfig, LiveEditDavServer, LiveEditDavServerHandle,
};
use konnext_net::mount_servers::MountToken;
use konnext_platform::error::PlatformError;
use konnext_platform::rezume_os::{
    WindowChooserEntry, build_youtube_timestamp_url, validate_http_handoff_url,
};
use konnext_platform::shared_root::{SandboxError, SharedRoot};
use konnext_proto::drive::MAX_DRIVE_PATH_BYTES;
use konnext_proto::error::ProtoError;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::phase4::{ReZumeDecision, ReZumeKind, ReZumeOffer};
use thiserror::Error;
use uuid::Uuid;

/// Maximum pending Preview offers buffered before rejecting new offers.
pub const MAX_PENDING_REZUME_OFFERS: usize = 64;

#[derive(Debug, Error)]
pub enum ReZumeError {
    #[error("protocol validation error: {0}")]
    Proto(#[from] ProtoError),
    #[error("network error: {0}")]
    Net(#[from] NetError),
    #[error("platform error: {0}")]
    Platform(#[from] PlatformError),
    #[error("sandbox error: {0}")]
    Sandbox(#[from] SandboxError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsafe ReZume URL: {0}")]
    UnsafeUrl(String),
    #[error("unsafe ReZume doc_path: {0}")]
    UnsafeDocPath(String),
    #[error("ReZume offer not found: {0}")]
    OfferNotFound(Uuid),
    #[error("duplicate ReZume offer id: {0}")]
    DuplicateOffer(Uuid),
    #[error("pending ReZume preview queue full")]
    QueueFull,
    #[error("selected Window Chooser window {0} not found")]
    WindowNotFound(u64),
    #[error("invalid ReZume offer: {0}")]
    InvalidOffer(String),
}

/// Pending `ReZume` Preview offer awaiting user Accept / Decline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingReZumeOffer {
    pub from_peer: CertFingerprint,
    pub offer: ReZumeOffer,
    pub received_at_ms: u64,
    pub https_recommended_warning: bool,
}

/// Outcome returned when the user accepts or declines a pending `ReZume` Preview offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReZumeDecisionOutcome {
    pub offer: ReZumeOffer,
    pub decision: ReZumeDecision,
    pub selected_window: Option<WindowChooserEntry>,
    pub https_recommended_warning: bool,
}

/// Coordinates `ReZume` Preview offers, Window Chooser entries, and TLS-WebDAV Live Edit hosts.
#[derive(Debug, Default)]
pub struct ReZumeCoordinator {
    pending: BTreeMap<Uuid, PendingReZumeOffer>,
    windows: Vec<WindowChooserEntry>,
    live_edit_hosts: HashMap<Uuid, LiveEditDavServerHandle>,
}

fn is_safe_doc_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= MAX_DRIVE_PATH_BYTES
        && !p.starts_with('/')
        && !p.contains(['\\', '\0', ':'])
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

impl ReZumeCoordinator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate a [`ReZumeOffer`] thoroughly; returns `true` when an `http://` (non-TLS)
    /// URL triggers the `https` recommended advisory warning.
    pub fn validate_offer_payload(offer: &ReZumeOffer) -> Result<bool, ReZumeError> {
        offer.validate()?;
        let mut https_warning = false;
        if let Some(url) = &offer.url {
            let validated = validate_http_handoff_url(url)
                .map_err(|e| ReZumeError::UnsafeUrl(e.to_string()))?;
            https_warning = !validated.is_https;
        }
        if let Some(doc_path) = &offer.doc_path
            && !is_safe_doc_path(doc_path)
        {
            return Err(ReZumeError::UnsafeDocPath(doc_path.clone()));
        }
        Ok(https_warning)
    }

    /// Build a validated browser-tab `ReZumeOffer`.
    pub fn build_browser_offer(
        app_name: impl Into<String>,
        title: impl Into<String>,
        url: impl Into<String>,
    ) -> Result<ReZumeOffer, ReZumeError> {
        let url_str = url.into();
        let validated = validate_http_handoff_url(&url_str)
            .map_err(|e| ReZumeError::UnsafeUrl(e.to_string()))?;
        let offer = ReZumeOffer {
            offer_id: Uuid::new_v4(),
            kind: ReZumeKind::BrowserTab,
            app_name: app_name.into(),
            title: title.into(),
            url: Some(validated.url),
            doc_path: None,
            live_edit_port: None,
            live_edit_cert_fp: None,
            live_edit_token: None,
        };
        offer.validate()?;
        Ok(offer)
    }

    /// Build a validated `YouTube` playback handoff offer normalized with `?t=<position_secs>`.
    pub fn build_youtube_offer(
        app_name: impl Into<String>,
        title: impl Into<String>,
        url: &str,
        position_secs: u32,
    ) -> Result<ReZumeOffer, ReZumeError> {
        let ts_url = build_youtube_timestamp_url(url, position_secs)
            .map_err(|e| ReZumeError::UnsafeUrl(e.to_string()))?;
        let offer = ReZumeOffer {
            offer_id: Uuid::new_v4(),
            kind: ReZumeKind::YouTubeVideo { position_secs },
            app_name: app_name.into(),
            title: title.into(),
            url: Some(ts_url),
            doc_path: None,
            live_edit_port: None,
            live_edit_cert_fp: None,
            live_edit_token: None,
        };
        offer.validate()?;
        Ok(offer)
    }

    /// Validate and enqueue an incoming `ReZumeOffer` into the Preview queue.
    pub fn receive_preview_offer(
        &mut self,
        from_peer: CertFingerprint,
        offer: ReZumeOffer,
        now_ms: u64,
    ) -> Result<PendingReZumeOffer, ReZumeError> {
        let https_recommended_warning = Self::validate_offer_payload(&offer)?;
        if self.pending.contains_key(&offer.offer_id) {
            return Err(ReZumeError::DuplicateOffer(offer.offer_id));
        }
        if self.pending.len() >= MAX_PENDING_REZUME_OFFERS {
            return Err(ReZumeError::QueueFull);
        }
        let entry = PendingReZumeOffer {
            from_peer,
            offer,
            received_at_ms: now_ms,
            https_recommended_warning,
        };
        self.pending.insert(entry.offer.offer_id, entry.clone());
        Ok(entry)
    }

    #[must_use]
    pub fn pending_offers(&self) -> Vec<&PendingReZumeOffer> {
        self.pending.values().collect()
    }

    /// Update the local Window Chooser candidate snapshot.
    pub fn set_window_chooser(&mut self, windows: Vec<WindowChooserEntry>) {
        self.windows = windows;
    }

    #[must_use]
    pub fn window_chooser(&self) -> &[WindowChooserEntry] {
        &self.windows
    }

    /// Look up a window from the active Window Chooser list by `window_id`.
    pub fn select_window(&self, window_id: u64) -> Result<&WindowChooserEntry, ReZumeError> {
        self.windows
            .iter()
            .find(|w| w.window_id == window_id)
            .ok_or(ReZumeError::WindowNotFound(window_id))
    }

    /// Accept or decline a pending Preview offer, optionally binding a Window Chooser target.
    pub fn decide_preview_offer(
        &mut self,
        offer_id: Uuid,
        accepted: bool,
        selected_window_id: Option<u64>,
        reason: Option<String>,
    ) -> Result<ReZumeDecisionOutcome, ReZumeError> {
        let selected_window = if accepted && let Some(wid) = selected_window_id {
            if self.windows.is_empty() {
                None
            } else {
                Some(self.select_window(wid)?.clone())
            }
        } else {
            None
        };

        let decision = ReZumeDecision {
            offer_id,
            accepted,
            selected_window_id: if accepted { selected_window_id } else { None },
            reason,
        };
        decision.validate()?;

        let pending = self
            .pending
            .remove(&offer_id)
            .ok_or(ReZumeError::OfferNotFound(offer_id))?;

        Ok(ReZumeDecisionOutcome {
            offer: pending.offer,
            decision,
            selected_window,
            https_recommended_warning: pending.https_recommended_warning,
        })
    }

    /// Start a TLS 1.3 `WebDAV` Live Edit server rooted at `root_dir` for `doc_path` and
    /// return the corresponding [`ReZumeOffer`].
    pub async fn start_live_edit_host(
        &mut self,
        root_dir: &Path,
        doc_path: &str,
        app_name: impl Into<String>,
        title: impl Into<String>,
        bind_ip: IpAddr,
    ) -> Result<ReZumeOffer, ReZumeError> {
        if !is_safe_doc_path(doc_path) {
            return Err(ReZumeError::UnsafeDocPath(doc_path.to_string()));
        }
        let root = SharedRoot::open(root_dir, false)?;
        let resolved = root.resolve(doc_path)?;
        let meta = tokio::fs::symlink_metadata(&resolved).await?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(ReZumeError::UnsafeDocPath(doc_path.to_string()));
        }

        let token = MountToken::generate();
        let cfg = LiveEditDavConfig::new(root, token.clone(), bind_ip);
        let handle = LiveEditDavServer::start(cfg).await?;
        let offer_id = Uuid::new_v4();
        let offer = ReZumeOffer {
            offer_id,
            kind: ReZumeKind::DocumentLiveEdit,
            app_name: app_name.into(),
            title: title.into(),
            url: None,
            doc_path: Some(doc_path.to_string()),
            live_edit_port: Some(handle.local_addr().port()),
            live_edit_cert_fp: Some(handle.cert_fingerprint()),
            live_edit_token: Some(token.as_str().to_string()),
        };
        if let Err(err) = offer.validate() {
            let _ = handle.shutdown().await;
            return Err(err.into());
        }

        self.live_edit_hosts.insert(offer_id, handle);
        Ok(offer)
    }

    /// Stop a single active Live Edit TLS-WebDAV host session.
    pub async fn stop_live_edit_host(&mut self, offer_id: Uuid) -> Result<(), ReZumeError> {
        let handle = self
            .live_edit_hosts
            .remove(&offer_id)
            .ok_or(ReZumeError::OfferNotFound(offer_id))?;
        handle.shutdown().await?;
        Ok(())
    }

    /// Gracefully shut down all hosted Live Edit TLS-WebDAV servers.
    pub async fn shutdown_all(&mut self) -> Result<(), ReZumeError> {
        let handles: Vec<LiveEditDavServerHandle> =
            self.live_edit_hosts.drain().map(|(_, h)| h).collect();
        for handle in handles {
            handle.shutdown().await?;
        }
        Ok(())
    }

    /// Construct a pinned TLS 1.3 `WebDAV` client for an accepted `DocumentLiveEdit` offer.
    pub fn connect_live_edit_client(
        offer: &ReZumeOffer,
        host_ip: IpAddr,
    ) -> Result<LiveEditDavClient, ReZumeError> {
        offer.validate()?;
        if offer.kind != ReZumeKind::DocumentLiveEdit {
            return Err(ReZumeError::InvalidOffer(
                "offer kind is not DocumentLiveEdit".into(),
            ));
        }
        let port = offer
            .live_edit_port
            .ok_or_else(|| ReZumeError::InvalidOffer("missing live_edit_port".into()))?;
        let cert_fp = offer
            .live_edit_cert_fp
            .ok_or_else(|| ReZumeError::InvalidOffer("missing live_edit_cert_fp".into()))?;
        let raw_token = offer
            .live_edit_token
            .as_deref()
            .ok_or_else(|| ReZumeError::InvalidOffer("missing live_edit_token".into()))?;
        let token = MountToken::from_secret(raw_token)?;
        let client = LiveEditDavClient::new(SocketAddr::new(host_ip, port), cert_fp, token)?;
        Ok(client)
    }
}
