//! Android JNI exports (`org.konnext.Konnext.KonnextBridge`) using `jni 0.22` safely with zero FFI panics.

use std::sync::{OnceLock, RwLock};

use jni::EnvUnowned;
use jni::errors::{Error as JniError, Result as JniResult, ThrowRuntimeExAndDefault};
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jint, jlong};

use crate::bridge_core::{
    BridgeError, FlavorCapabilities, MobileFlavorKind, MobileRuntime, compute_file_blake3_hex,
    compute_photo_backup_delta_json, map_usb_key_json, push_call_event_checked,
    push_sms_summary_checked, verify_sas_token_constant_time,
};

static RUNTIME: OnceLock<RwLock<Option<MobileRuntime>>> = OnceLock::new();

fn runtime_slot() -> &'static RwLock<Option<MobileRuntime>> {
    RUNTIME.get_or_init(|| RwLock::new(None))
}

fn jni_err(err: &BridgeError) -> JniError {
    JniError::ParseFailed(err.to_string())
}

fn with_runtime<T>(f: impl FnOnce(&MobileRuntime) -> Result<T, BridgeError>) -> JniResult<T> {
    let guard = runtime_slot()
        .read()
        .map_err(|_| JniError::ParseFailed("runtime lock poisoned".into()))?;
    let rt = guard
        .as_ref()
        .ok_or_else(|| JniError::ParseFailed("Konnext native engine not initialized".into()))?;
    f(rt).map_err(|e| jni_err(&e))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeInitEngine<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    device_id: JString<'caller>,
    device_name: JString<'caller>,
    flavor: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let id = device_id.try_to_string(env)?;
            let name = device_name.try_to_string(env)?;
            let flavor_raw = flavor.try_to_string(env)?;
            let kind = MobileFlavorKind::parse_tag(&flavor_raw).map_err(|e| jni_err(&e))?;
            let rt = MobileRuntime::new(&id, &name, kind).map_err(|e| jni_err(&e))?;
            let caps = FlavorCapabilities::for_flavor(kind);
            {
                let mut guard = runtime_slot()
                    .write()
                    .map_err(|_| JniError::ParseFailed("runtime lock poisoned".into()))?;
                *guard = Some(rt);
            }
            let summary = serde_json::json!({
                "initialized": true,
                "deviceId": id,
                "deviceName": name,
                "capabilities": caps,
            });
            JString::from_str(env, summary.to_string())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeFlavorInfo<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    flavor: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let flavor_raw = flavor.try_to_string(env)?;
            let kind = MobileFlavorKind::parse_tag(&flavor_raw).map_err(|e| jni_err(&e))?;
            let json = serde_json::to_string(&FlavorCapabilities::for_flavor(kind))
                .map_err(|e| JniError::ParseFailed(e.to_string()))?;
            JString::from_str(env, json)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeSetPhoneNetState<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    active: jboolean,
    cellular_connected: jboolean,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let stats = with_runtime(|rt| {
                rt.set_phonenet_state(active, cellular_connected);
                Ok(rt.phonenet_stats())
            })?;
            let json = serde_json::json!({
                "active": stats.active,
                "cellularConnected": stats.cellular_connected,
                "activeTunnels": stats.active_tunnels,
                "bytesTx": stats.bytes_tx,
                "bytesRx": stats.bytes_rx,
            });
            JString::from_str(env, json.to_string())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeEnqueuePhoneNetOutbound<
    'caller,
>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    packet: JByteArray<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> JniResult<jboolean> {
            let bytes = env.convert_byte_array(&packet)?;
            with_runtime(|rt| rt.enqueue_phonenet_outbound(&bytes))?;
            Ok(true)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativePollPhoneNetOutbound<
    'caller,
>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JByteArray<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JByteArray<'caller>> {
            let pkt_opt = with_runtime(|rt| Ok(rt.poll_phonenet_outbound()))?;
            match pkt_opt {
                Some(pkt) => env.byte_array_from_slice(&pkt),
                None => Ok(JByteArray::default()),
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativePushPhoneNetInbound<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    packet: JByteArray<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> JniResult<jboolean> {
            let bytes = env.convert_byte_array(&packet)?;
            with_runtime(|rt| rt.push_phonenet_inbound(&bytes))?;
            Ok(true)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativePollPhoneNetInbound<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JByteArray<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JByteArray<'caller>> {
            let pkt_opt = with_runtime(|rt| Ok(rt.poll_phonenet_inbound()))?;
            match pkt_opt {
                Some(pkt) => env.byte_array_from_slice(&pkt),
                None => Ok(JByteArray::default()),
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativePushSmsSummary<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    flavor: JString<'caller>,
    thread_id: JString<'caller>,
    contact_name: JString<'caller>,
    address: JString<'caller>,
    snippet: JString<'caller>,
    timestamp_ms: jlong,
    unread_count: jint,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let flavor_raw = flavor.try_to_string(env)?;
            let kind = MobileFlavorKind::parse_tag(&flavor_raw).map_err(|e| jni_err(&e))?;
            let tid = thread_id.try_to_string(env)?;
            let cname = contact_name.try_to_string(env)?;
            let addr = address.try_to_string(env)?;
            let body = snippet.try_to_string(env)?;
            let ts = u64::try_from(timestamp_ms)
                .map_err(|_| JniError::ParseFailed("negative timestamp_ms".into()))?;
            let unread = u32::try_from(unread_count)
                .map_err(|_| JniError::ParseFailed("negative unread_count".into()))?;
            let json = push_sms_summary_checked(kind, &tid, &cname, &addr, &body, ts, unread)
                .map_err(|e| jni_err(&e))?;
            JString::from_str(env, json)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativePushCallEvent<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    flavor: JString<'caller>,
    call_id: JString<'caller>,
    state: JString<'caller>,
    number: JString<'caller>,
    display_name: JString<'caller>,
    bluetooth_hfp_active: jboolean,
    auto_pause_media: jboolean,
    timestamp_ms: jlong,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let flavor_raw = flavor.try_to_string(env)?;
            let kind = MobileFlavorKind::parse_tag(&flavor_raw).map_err(|e| jni_err(&e))?;
            let cid = call_id.try_to_string(env)?;
            let st = state.try_to_string(env)?;
            let num = number.try_to_string(env)?;
            let dname = display_name.try_to_string(env)?;
            let ts = u64::try_from(timestamp_ms)
                .map_err(|_| JniError::ParseFailed("negative timestamp_ms".into()))?;
            let json = push_call_event_checked(
                kind,
                &cid,
                &st,
                &num,
                &dname,
                bluetooth_hfp_active,
                auto_pause_media,
                ts,
            )
            .map_err(|e| jni_err(&e))?;
            JString::from_str(env, json)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeComputeFileBlake3<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    path: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let path_str = path.try_to_string(env)?;
            let hex = compute_file_blake3_hex(&path_str).map_err(|e| jni_err(&e))?;
            JString::from_str(env, hex)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeComputePhotoBackupDelta<
    'caller,
>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    manifest_json: JString<'caller>,
    existing_hashes_json: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let manifest = manifest_json.try_to_string(env)?;
            let hashes = existing_hashes_json.try_to_string(env)?;
            let delta =
                compute_photo_backup_delta_json(&manifest, &hashes).map_err(|e| jni_err(&e))?;
            JString::from_str(env, delta)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeMapUsbKey<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    scancode: jint,
    modifiers: jint,
    pressed: jboolean,
    iso_layout: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let sc = u32::try_from(scancode)
                .map_err(|_| JniError::ParseFailed("negative scancode".into()))?;
            let mods = u8::try_from(modifiers)
                .map_err(|_| JniError::ParseFailed("modifiers out of u8 range".into()))?;
            let layout = iso_layout.try_to_string(env)?;
            let json = map_usb_key_json(sc, mods, pressed, &layout).map_err(|e| jni_err(&e))?;
            JString::from_str(env, json)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeBuildPairQr<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    device_id: JString<'caller>,
    fingerprint_hex: JString<'caller>,
    host: JString<'caller>,
    port: jint,
    sas_code: JString<'caller>,
    expires_unix_secs: jlong,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let id = device_id.try_to_string(env)?;
            let fp = fingerprint_hex.try_to_string(env)?;
            let h = host.try_to_string(env)?;
            let p = u16::try_from(port)
                .map_err(|_| JniError::ParseFailed("port out of u16 range".into()))?;
            let sas = sas_code.try_to_string(env)?;
            let exp = u64::try_from(expires_unix_secs)
                .map_err(|_| JniError::ParseFailed("negative expiry".into()))?;
            let rt = MobileRuntime::new(&id, "Android", MobileFlavorKind::Standard)
                .map_err(|e| jni_err(&e))?;
            let bundle = rt
                .build_pair_qr(&fp, &h, p, &sas, exp)
                .map_err(|e| jni_err(&e))?;
            JString::from_str(env, bundle.uri)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextBridge_nativeVerifySasToken<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sas_code: JString<'caller>,
    expected_sas_code: JString<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> JniResult<jboolean> {
            let sas = sas_code.try_to_string(env)?;
            let expected = expected_sas_code.try_to_string(env)?;
            verify_sas_token_constant_time(&sas, &expected).map_err(|e| jni_err(&e))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextIssueReporter_nativeValidateIssueUrl<
    'caller,
>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    url: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let raw_url = url.try_to_string(env)?;
            let validated =
                crate::diagnostics::validate_github_issue_url(&raw_url).map_err(|e| jni_err(&e))?;
            JString::from_str(env, validated)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextIssueReporter_nativeRedactDiagnostics<
    'caller,
>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    raw: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let input = raw.try_to_string(env)?;
            let redacted = crate::diagnostics::redact_diagnostics(&input);
            JString::from_str(env, redacted)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_konnext_Konnext_KonnextIssueReporter_nativeBuildIssueUrl<
    'caller,
>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    kind: JString<'caller>,
    title: JString<'caller>,
    os_platform: JString<'caller>,
    konnext_version: JString<'caller>,
    diagnostics: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> JniResult<JString<'caller>> {
            let k = kind.try_to_string(env)?;
            let t = title.try_to_string(env)?;
            let os = os_platform.try_to_string(env)?;
            let ver = konnext_version.try_to_string(env)?;
            let diag = diagnostics.try_to_string(env)?;
            let url = crate::diagnostics::validate_and_format_issue_url(&k, &t, &os, &ver, &diag)
                .map_err(|e| jni_err(&e))?;
            JString::from_str(env, url)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}
