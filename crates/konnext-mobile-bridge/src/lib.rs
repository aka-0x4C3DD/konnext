pub mod bridge_core;
pub mod jni_bridge;
pub mod uniffi_bridge;

use jni::EnvUnowned;
use jni::objects::JClass;
use jni::sys::jint;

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
