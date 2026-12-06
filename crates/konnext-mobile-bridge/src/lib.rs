pub mod bridge_core;
pub mod diagnostics;
pub mod jni_bridge;
pub mod uniffi_bridge;

#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
pub use konnext_net::phonenet::{PhoneNetPacketBridge, PhoneNetSsrfPolicy};
#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
pub use konnext_net::usb_adb::{AdbClient, UsbKeyboardPassthrough};
#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
pub use konnext_proto::pairing::PairQrPayload;

use jni::EnvUnowned;
use jni::objects::JClass;
use jni::sys::jint;

use crate::uniffi_bridge::IosBridgeError;

pub use crate::diagnostics::{
    ISSUE_NEW_PREFIX, MAX_ISSUE_URL_BYTES, redact_diagnostics, validate_and_format_issue_url,
    validate_github_issue_url as validate_github_issue_url_checked,
};

uniffi::setup_scaffolding!();

pub const BRIDGE_PROTOCOL_VERSION: u16 = 1;

#[uniffi::export]
#[must_use]
pub fn bridge_app_id() -> String {
    "org.konnext.Konnext".to_string()
}

#[uniffi::export]
#[must_use]
pub const fn bridge_protocol_version() -> u16 {
    BRIDGE_PROTOCOL_VERSION
}

#[uniffi::export]
#[must_use]
#[allow(clippy::needless_pass_by_value)]
pub fn redact_diagnostic_text(raw: String) -> String {
    redact_diagnostics(&raw)
}

#[uniffi::export]
#[allow(clippy::needless_pass_by_value)]
pub fn validate_github_issue_url(url: String) -> Result<String, IosBridgeError> {
    Ok(validate_github_issue_url_checked(&url)?)
}

#[uniffi::export]
#[allow(clippy::needless_pass_by_value)]
pub fn build_github_issue_url(
    kind: String,
    title: String,
    os_platform: String,
    konnext_version: String,
    diagnostics: String,
) -> Result<String, IosBridgeError> {
    Ok(validate_and_format_issue_url(
        &kind,
        &title,
        &os_platform,
        &konnext_version,
        &diagnostics,
    )?)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_nativeProtocolVersion<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jint {
    jint::from(BRIDGE_PROTOCOL_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_metadata_smoke_check() {
        assert_eq!(bridge_app_id(), "org.konnext.Konnext");
        assert_eq!(bridge_protocol_version(), 1);
    }
}
