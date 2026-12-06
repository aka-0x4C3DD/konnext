//! Thin adapter over `konnext-proto/src/diagnostics.rs` providing
//! `konnext-tv`-typed issue reporting, QR target URLs, secret redaction, and
//! consent-gated diagnostic bundle export without requiring the `konnext-proto`
//! crate on default TV targets.

use std::fmt;
use std::path::{Component, Path, PathBuf};

#[allow(dead_code)]
#[path = "../../konnext-proto/src/diagnostics.rs"]
mod shared;

pub const REPO_BASE_URL: &str = "https://github.com/aka-0x4C3DD/konnext";
pub const ISSUE_NEW_PREFIX: &str = shared::GITHUB_ISSUES_NEW_BASE;
pub const ISSUE_BUG_TEMPLATE_SHORT_URL: &str =
    "https://github.com/aka-0x4C3DD/konnext/issues/new?template=bug_report.yml&labels=bug";
pub const ISSUE_FEEDBACK_TEMPLATE_SHORT_URL: &str = "https://github.com/aka-0x4C3DD/konnext/issues/new?template=feature_request.yml&labels=enhancement";
pub const MAX_ISSUE_URL_BYTES: usize = shared::MAX_GITHUB_ISSUE_URL_BYTES;
pub const REDACTED_BUNDLE_FILENAME: &str = shared::REDACTED_BUNDLE_FILENAME;

pub use shared::{IssueReportKind, IssueUrlError, validate_github_issue_url};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueReportInput<'a> {
    pub kind: IssueReportKind,
    pub title: &'a str,
    pub os_platform: &'a str,
    pub konnext_version: &'a str,
    pub diagnostics: &'a str,
}

#[derive(Debug)]
pub enum DiagnosticExportError {
    ConsentRequired,
    UnsafePath(String),
    Io(std::io::Error),
}

impl fmt::Display for DiagnosticExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConsentRequired => {
                f.write_str("explicit user consent is required before exporting diagnostics")
            }
            Self::UnsafePath(msg) => write!(f, "unsafe export path rejected: {msg}"),
            Self::Io(err) => write!(f, "diagnostic export I/O failed: {err}"),
        }
    }
}

impl std::error::Error for DiagnosticExportError {}

impl From<std::io::Error> for DiagnosticExportError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Scrub PEM blocks, keyed secrets, pairing URIs, OTP/SAS codes, OS user paths,
/// MAC addresses, and emails from TV diagnostic text.
#[must_use]
pub fn redact_tv_diagnostics(input: &str) -> String {
    shared::redact_diagnostics(input)
}

/// Build an RFC 3986 percent-encoded, secret-redacted `GitHub` `issues/new` URL
/// for `konnext-tv` bounded strictly to `<= 6144` bytes (no API token or
/// automated log upload).
pub fn build_tv_issue_url(input: &IssueReportInput<'_>) -> Result<String, IssueUrlError> {
    let title = shared::truncate_utf8_bytes(input.title.trim(), 160).to_string();
    let url = shared::build_github_issue_url(
        input.kind,
        &shared::IssueReportInput {
            summary: title.clone(),
            title,
            os_platform: shared::truncate_utf8_bytes(input.os_platform.trim(), 48).to_string(),
            konnext_version: shared::truncate_utf8_bytes(input.konnext_version.trim(), 48)
                .to_string(),
            diagnostics: input.diagnostics.trim().to_string(),
        },
    );
    validate_github_issue_url(&url)
}

/// Atomically write a redacted diagnostic bundle to `dest_dir/konnext-diagnostics-redacted.txt`
/// (`0600` on `Unix`) only when `user_consented == true`.
pub(crate) fn write_consented_redacted_bundle(
    dest_dir: &Path,
    user_consented: bool,
    raw_report: &str,
) -> Result<PathBuf, DiagnosticExportError> {
    if !user_consented {
        return Err(DiagnosticExportError::ConsentRequired);
    }
    if dest_dir.as_os_str().is_empty() || dest_dir.to_string_lossy().contains('\0') {
        return Err(DiagnosticExportError::UnsafePath(
            "empty or NUL destination directory".to_string(),
        ));
    }
    if dest_dir
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(DiagnosticExportError::UnsafePath(
            "parent directory traversal '..' is disallowed".to_string(),
        ));
    }
    shared::export_redacted_diagnostic_bundle(
        dest_dir,
        REDACTED_BUNDLE_FILENAME,
        user_consented,
        raw_report,
        None,
    )
    .map_err(|err| match err {
        shared::DiagnosticExportError::ConsentRequired => DiagnosticExportError::ConsentRequired,
        shared::DiagnosticExportError::InvalidFileName(msg) => {
            DiagnosticExportError::UnsafePath(msg)
        }
        shared::DiagnosticExportError::SymlinkRejected(path) => {
            DiagnosticExportError::UnsafePath(format!("symlink path rejected: {}", path.display()))
        }
        shared::DiagnosticExportError::Io(io_err) => DiagnosticExportError::Io(io_err),
    })
}
