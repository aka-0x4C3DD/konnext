//! Thin adapter over `konnext-proto/src/diagnostics.rs` providing
//! `BridgeError`-typed diagnostic redaction and `GitHub` `issues/new` URL
//! validation/formatting shared across Android `JNI` and iOS `UniFFI` bridges.

use crate::bridge_core::BridgeError;

#[allow(dead_code)]
#[path = "../../konnext-proto/src/diagnostics.rs"]
mod shared;

pub const ISSUE_NEW_PREFIX: &str = shared::GITHUB_ISSUES_NEW_BASE;
pub const MAX_ISSUE_URL_BYTES: usize = shared::MAX_GITHUB_ISSUE_URL_BYTES;

/// Scrub PEM blocks, keyed secrets, pairing URIs, OTP/SAS codes, OS user paths,
/// MAC addresses, and emails from diagnostic text.
#[must_use]
pub fn redact_diagnostics(input: &str) -> String {
    shared::redact_diagnostics(input)
}

/// Validate that `url` targets `https://github.com/aka-0x4C3DD/konnext/issues/new`
/// with strict `RFC 3986` `%XX` hex triplets, safe URI chars, and `<= 6144` bytes.
pub fn validate_github_issue_url(url: &str) -> Result<String, BridgeError> {
    shared::validate_github_issue_url(url).map_err(|err| BridgeError::InvalidInput(err.to_string()))
}

/// Redact all arguments, build a bounded (`<= 6144` bytes) RFC 3986 percent-encoded
/// `GitHub` `issues/new` URL, and validate the final URL.
pub fn validate_and_format_issue_url(
    kind: &str,
    title: &str,
    os_platform: &str,
    konnext_version: &str,
    diagnostics: &str,
) -> Result<String, BridgeError> {
    let report_kind = match kind.trim().to_ascii_lowercase().as_str() {
        "bug" | "bug_report" => shared::IssueReportKind::BugReport,
        "feedback" | "feature" | "feature_request" | "enhancement" => {
            shared::IssueReportKind::Feedback
        }
        other => {
            return Err(BridgeError::InvalidInput(format!(
                "unsupported issue report kind '{other}'"
            )));
        }
    };

    let clean_title = shared::truncate_utf8_bytes(title.trim(), 160).to_string();
    let url = shared::build_github_issue_url(
        report_kind,
        &shared::IssueReportInput {
            summary: clean_title.clone(),
            title: clean_title,
            os_platform: shared::truncate_utf8_bytes(os_platform.trim(), 48).to_string(),
            konnext_version: shared::truncate_utf8_bytes(konnext_version.trim(), 48).to_string(),
            diagnostics: diagnostics.trim().to_string(),
        },
    );
    validate_github_issue_url(&url)
}
