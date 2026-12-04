use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use konnext_platform::battery_power::{
    execute_authorized_overview_action, parse_pmset_batt, probe_battery_status,
    probe_linux_power_supply,
};
use konnext_platform::camera_gamepad::{
    GAMEPAD_IDLE_RELEASE_TIMEOUT, GamepadIdleTracker, GamepadInjectorState, GamepadState, button,
    probe_gamepad_injector_state,
};
use konnext_platform::persistent_clipboard::{
    ClipboardHistoryConfig, ClipboardItemSensitivity, ClipboardPayload, MAX_HISTORY_TTL_SECS,
    MIN_HISTORY_TTL_SECS, PersistentClipboardStore, encode_rgba_to_png, validate_and_decode_png,
};
use konnext_platform::shell_hooks::{
    ShellHookPaths, build_send_argv, install_user_hooks_at, remove_user_hooks_at,
    render_kde_service_menu, render_macos_workflow_plists, render_nautilus_script,
    render_windows_registry_command, validate_send_paths,
};
use konnext_platform::ssh_config::{
    SshHostConfig, remove_ssh_config, render_managed_ssh_block, upsert_ssh_config,
};
use konnext_platform::virtual_display::VirtualDisplayManager;
use konnext_platform::win_mac_drivers::{
    Ds4Report, Ds4SubmitReport, IDD_MAX_DIMENSION, IDD_MIN_DIMENSION, IOCTL_DS4_SUBMIT_REPORT,
    IOCTL_VIGEM_CHECK_VERSION, IOCTL_VIGEM_PLUGIN_TARGET, IOCTL_VIGEM_UNPLUG_TARGET,
    IOCTL_VIGEM_WAIT_DEVICE_READY, IOCTL_XUSB_SUBMIT_REPORT, VigEmCheckVersion, VigEmPluginTarget,
    VigEmUnplugTarget, VigEmWaitDeviceReady, XusbReport, XusbSubmitReport,
    enumerate_system_cameras, gamepad_state_to_ds4_report, gamepad_state_to_xusb_report,
    probe_macos_cg_virtual_display, probe_macos_cmio_camera, probe_vigembus, probe_windows_idd,
    probe_windows_virtual_camera, validate_virtual_display_spec,
};
use konnext_proto::desktop_deep::{
    OverviewQuickAction, chunk_clipboard_png, reassemble_clipboard_png,
};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::MAX_CLIPBOARD_IMAGE_BYTES;
use konnext_proto::screen::{MAX_VIRTUAL_DISPLAYS, VirtualDisplayConfig};
use konnext_proto::{Capability, CapabilitySet};

#[test]
fn vigembus_ioctl_codes_and_xusb_ds4_report_conversions_match_protocol() {
    // FILE_DEVICE_BUSENUM (0x2A), METHOD_BUFFERED (0), FILE_WRITE_DATA (2)
    assert_eq!(IOCTL_VIGEM_PLUGIN_TARGET, 0x002A_A004);
    assert_eq!(IOCTL_VIGEM_UNPLUG_TARGET, 0x002A_A008);
    assert_eq!(IOCTL_VIGEM_CHECK_VERSION, 0x002A_A00C);
    assert_eq!(IOCTL_VIGEM_WAIT_DEVICE_READY, 0x002A_A010);
    assert_eq!(IOCTL_XUSB_SUBMIT_REPORT, 0x002A_A808);
    assert_eq!(IOCTL_DS4_SUBMIT_REPORT, 0x002A_A80C);

    assert_eq!(size_of::<VigEmCheckVersion>(), 8);
    assert_eq!(size_of::<VigEmPluginTarget>(), 16);
    assert_eq!(size_of::<VigEmUnplugTarget>(), 8);
    assert_eq!(size_of::<VigEmWaitDeviceReady>(), 8);
    assert_eq!(size_of::<XusbReport>(), 12);
    assert_eq!(size_of::<XusbSubmitReport>(), 20);
    assert_eq!(size_of::<Ds4Report>(), 9);
    assert_eq!(size_of::<Ds4SubmitReport>(), 17);

    let state = GamepadState {
        buttons_mask: button::SOUTH | button::EAST | button::START | button::DPAD_UP,
        lx: 12_345,
        ly: 20_000,
        rx: -16_000,
        ry: -32_767,
        lt: 180,
        rt: 255,
    };
    let xusb = gamepad_state_to_xusb_report(&state);
    assert_eq!(xusb.thumb_lx, 12_345);
    assert_eq!(xusb.thumb_ly, 20_000);
    assert_eq!(xusb.thumb_rx, -16_000);
    assert_eq!(xusb.thumb_ry, -32_767);
    assert_eq!(xusb.left_trigger, 180);
    assert_eq!(xusb.right_trigger, 255);
    // A(0x1000) | B(0x2000) | START(0x0010) | DPAD_UP(0x0001)
    assert_eq!(xusb.buttons, 0x3011);

    let ds4 = gamepad_state_to_ds4_report(&state);
    assert!(ds4.thumb_lx > 160);
    assert!(ds4.thumb_ly < 80, "DS4 +Y is down, so up stick is < 128");
    assert!(ds4.thumb_rx < 90);
    assert_eq!(ds4.thumb_ry, 255);
    assert_eq!(ds4.trigger_l, 180);
    assert_eq!(ds4.trigger_r, 255);
    // Lower nibble 0 = North/Up, Cross (1<<5), Circle (1<<6), Options (1<<13)
    assert_eq!(ds4.buttons & 0x0F, 0x00);
    assert_ne!(ds4.buttons & (1 << 5), 0);
    assert_ne!(ds4.buttons & (1 << 6), 0);
    assert_ne!(ds4.buttons & (1 << 13), 0);

    let neutral_ds4 = gamepad_state_to_ds4_report(&GamepadState::default());
    assert_eq!(
        (
            neutral_ds4.thumb_lx,
            neutral_ds4.thumb_ly,
            neutral_ds4.thumb_rx,
            neutral_ds4.thumb_ry
        ),
        (128, 128, 128, 128)
    );
    assert_eq!(neutral_ds4.buttons & 0x0F, 0x08);
}

#[test]
fn windows_idd_and_macos_cg_virtual_display_specs_enforce_bounds_and_cap() {
    let ok = VirtualDisplayConfig {
        id: 0,
        name: "Desk Ext".into(),
        width: 2560,
        height: 1440,
        refresh_hz: 120,
        scale_percent: 200,
        enabled: true,
    };
    let spec = validate_virtual_display_spec(&ok).expect("valid 2560x1440 HiDPI");
    assert_eq!(spec.width, 2560);
    assert_eq!(spec.height, 1440);
    assert!(spec.hi_dpi);

    let too_small = VirtualDisplayConfig {
        width: IDD_MIN_DIMENSION - 1,
        ..ok.clone()
    };
    assert!(validate_virtual_display_spec(&too_small).is_err());

    let too_large = VirtualDisplayConfig {
        width: IDD_MAX_DIMENSION + 1,
        ..ok.clone()
    };
    assert!(validate_virtual_display_spec(&too_large).is_err());

    let too_many = VirtualDisplayConfig {
        id: u8::try_from(MAX_VIRTUAL_DISPLAYS).expect("10 fits u8"),
        ..ok
    };
    assert!(validate_virtual_display_spec(&too_many).is_err());

    // Live probes on current OS must complete cleanly and honestly without panicking.
    for probe in [
        probe_vigembus(),
        probe_windows_idd(),
        probe_windows_virtual_camera(),
        probe_macos_cg_virtual_display(),
        probe_macos_cmio_camera(),
    ] {
        assert_ne!(probe.driver_name, "");
        assert_ne!(probe.detail, "");
    }

    let _ = enumerate_system_cameras();
}

#[tokio::test]
async fn virtual_display_manager_detect_and_teardown_across_platforms() {
    let oversized = VirtualDisplayConfig {
        id: 0,
        name: "Bad".into(),
        width: 20_000,
        height: 4320,
        refresh_hz: 60,
        scale_percent: 100,
        enabled: true,
    };

    #[cfg(not(target_os = "linux"))]
    let mut mgr = VirtualDisplayManager::detect()
        .await
        .expect("detect virtual display manager without panic");

    #[cfg(target_os = "linux")]
    let mut mgr = match VirtualDisplayManager::detect().await {
        Ok(mgr) => mgr,
        Err(konnext_platform::error::PlatformError::DisplayKvm(reason)) => {
            assert_ne!(reason, "");
            if std::env::var_os("DISPLAY").is_some()
                && let Ok(x11_mgr) = VirtualDisplayManager::x11()
            {
                x11_mgr
            } else {
                return;
            }
        }
        Err(err) => panic!("unexpected virtual display detect error: {err}"),
    };

    assert_eq!(mgr.configs(), Vec::new());
    mgr.clear_all().await.expect("clear empty manager");
    assert!(mgr.apply(oversized).await.is_err());
}

#[test]
fn gamepad_idle_tracker_auto_releases_after_30s_and_on_revoke_or_disconnect() {
    assert_eq!(GAMEPAD_IDLE_RELEASE_TIMEOUT, Duration::from_secs(30));

    let peer_a = CertFingerprint([0x11; 32]);
    let peer_b = CertFingerprint([0x22; 32]);
    let start = Instant::now();
    let mut tracker = GamepadIdleTracker::new(GAMEPAD_IDLE_RELEASE_TIMEOUT);

    let active_a = GamepadState {
        buttons_mask: button::SOUTH | button::LEFT_SHOULDER,
        lx: 15_000,
        ly: -12_000,
        rx: 0,
        ry: 0,
        lt: 99,
        rt: 0,
    }
    .to_datagram(0, 1);
    let active_b = GamepadState {
        buttons_mask: button::NORTH,
        lx: 0,
        ly: 0,
        rx: 5_000,
        ry: 0,
        lt: 0,
        rt: 200,
    }
    .to_datagram(1, 7);

    assert!(tracker.record_input_at(peer_a, &active_a, start));
    assert!(tracker.record_input_at(peer_b, &active_b, start + Duration::from_secs(10)));
    assert_eq!(tracker.active_count(), 2);

    // At +29s neither controller has hit 30s idle.
    assert_eq!(
        tracker.poll_expired_at(start + Duration::from_secs(29)),
        Vec::new()
    );

    // At +30s peer_a expires and emits a neutral zeroed release datagram, while peer_b stays active.
    let expired = tracker.poll_expired_at(start + Duration::from_secs(30));
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].peer_fp, peer_a);
    assert_eq!(expired[0].controller_id, 0);
    assert_eq!(
        GamepadState::from_datagram(&expired[0].neutral_datagram),
        Some(GamepadState::default())
    );
    assert_eq!(tracker.active_count(), 1);

    // Immediate teardown on revoke or disconnect releases peer_b immediately.
    let revoked = tracker.revoke_or_disconnect_peer(&peer_b);
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0].peer_fp, peer_b);
    assert_eq!(revoked[0].controller_id, 1);
    assert_eq!(
        GamepadState::from_datagram(&revoked[0].neutral_datagram),
        Some(GamepadState::default())
    );
    assert_eq!(tracker.active_count(), 0);
}

#[test]
fn gamepad_injector_state_reports_honest_platform_status() {
    let state = probe_gamepad_injector_state();
    if cfg!(target_os = "macos") {
        assert!(matches!(state, GamepadInjectorState::SendOnlyMacOs { .. }));
    } else {
        assert!(matches!(
            state,
            GamepadInjectorState::Ready | GamepadInjectorState::Unavailable { .. }
        ));
    }
}

#[test]
fn battery_probe_parses_real_sysfs_and_pmset_fixtures_and_runs_live_os_probe() {
    let dir = tempfile::tempdir().unwrap();
    // Desktop / AC-only without batteries.
    let ac = dir.path().join("AC");
    fs::create_dir_all(&ac).unwrap();
    fs::write(ac.join("type"), "Mains\n").unwrap();
    fs::write(ac.join("online"), "1\n").unwrap();
    let desktop = probe_linux_power_supply(dir.path());
    assert!(!desktop.present);
    assert_eq!(desktop.percent, 0);
    assert!(!desktop.charging);
    desktop.validate().unwrap();

    // Peripheral mouse battery (`scope = Device`) must be ignored as laptop host battery.
    let mouse = dir.path().join("hidpp_battery_0");
    fs::create_dir_all(&mouse).unwrap();
    fs::write(mouse.join("type"), "Battery\n").unwrap();
    fs::write(mouse.join("scope"), "Device\n").unwrap();
    fs::write(mouse.join("present"), "1\n").unwrap();
    fs::write(mouse.join("capacity"), "42\n").unwrap();
    fs::write(mouse.join("status"), "Discharging\n").unwrap();
    assert!(!probe_linux_power_supply(dir.path()).present);

    // Real system laptop battery (`BAT0`) charging.
    let bat0 = dir.path().join("BAT0");
    fs::create_dir_all(&bat0).unwrap();
    fs::write(bat0.join("type"), "Battery\n").unwrap();
    fs::write(bat0.join("scope"), "System\n").unwrap();
    fs::write(bat0.join("present"), "1\n").unwrap();
    fs::write(bat0.join("capacity"), "87\n").unwrap();
    fs::write(bat0.join("status"), "Charging\n").unwrap();
    let charging = probe_linux_power_supply(dir.path());
    assert!(charging.present);
    assert_eq!(charging.percent, 87);
    assert!(charging.charging);
    charging.validate().unwrap();

    fs::write(bat0.join("status"), "Discharging\n").unwrap();
    let discharging = probe_linux_power_supply(dir.path());
    assert!(discharging.present);
    assert_eq!(discharging.percent, 87);
    assert!(!discharging.charging);
    discharging.validate().unwrap();

    // macOS `pmset -g batt` parsing including "not charging" trap.
    let mac_desktop = parse_pmset_batt("Now drawing from 'AC Power'\n");
    assert!(!mac_desktop.present);
    mac_desktop.validate().unwrap();

    let mac_charging = parse_pmset_batt(
        "Now drawing from 'AC Power'\n -InternalBattery-0 (id=12345)   74%; charging; 0:42 remaining present: true\n",
    );
    assert!(mac_charging.present);
    assert_eq!(mac_charging.percent, 74);
    assert!(mac_charging.charging);

    let mac_not_charging = parse_pmset_batt(
        "Now drawing from 'AC Power'\n -InternalBattery-0 (id=12345)   80%; AC attached; not charging present: true\n",
    );
    assert!(mac_not_charging.present);
    assert_eq!(mac_not_charging.percent, 80);
    assert!(!mac_not_charging.charging);

    // Live OS probe must always return protocol-valid status.
    probe_battery_status().validate().unwrap();
}

#[test]
fn overview_quick_actions_enforce_capabilities_and_volume_bounds() {
    let desk = CapabilitySet::default_desk();
    assert!(
        execute_authorized_overview_action(OverviewQuickAction::LockScreen, desk).is_err(),
        "LockScreen requires Capability::Power"
    );
    assert!(
        execute_authorized_overview_action(OverviewQuickAction::Sleep, desk).is_err(),
        "Sleep requires Capability::Power"
    );
    assert!(
        execute_authorized_overview_action(OverviewQuickAction::SetDoNotDisturb(true), desk)
            .is_err(),
        "DND requires Capability::Power"
    );
    assert!(
        execute_authorized_overview_action(OverviewQuickAction::Ring, desk).is_err(),
        "Ring requires Capability::Audio"
    );
    assert!(
        execute_authorized_overview_action(OverviewQuickAction::SetMasterVolume(50), desk).is_err(),
        "Master volume requires Capability::Audio"
    );

    let mut full = desk;
    full.grant(Capability::Audio);
    assert!(
        execute_authorized_overview_action(OverviewQuickAction::SetMasterVolume(101), full)
            .is_err(),
        "Volume > 100 must fail validation"
    );
}

#[test]
fn persistent_clipboard_aead_encrypts_at_rest_enforces_0600_and_never_leaks_plaintext() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("clipboard_history.enc");
    let key_dir = dir.path().join("keys");
    let cfg = ClipboardHistoryConfig::new(7 * 86_400, 16).unwrap();

    let secret_text = "konnext-top-secret-clipboard-line-9941";
    let png = encode_rgba_to_png(
        2,
        2,
        &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 9, 8, 7, 255],
    )
    .expect("encode 2x2 png");
    let png_hash = *blake3::hash(&png).as_bytes();

    {
        let mut store =
            PersistentClipboardStore::open_file_key_only(&store_path, &key_dir, "tdd", cfg)
                .expect("open encrypted clipboard store");
        store
            .record_at(
                ClipboardPayload::Text(secret_text.to_string()),
                ClipboardItemSensitivity::default(),
                false,
                1_700_000_000,
            )
            .expect("record text");
        store
            .record_at(
                ClipboardPayload::Png(png.clone()),
                ClipboardItemSensitivity::default(),
                true,
                1_700_000_010,
            )
            .expect("record png");
    }

    let raw_bytes = fs::read(&store_path).expect("read encrypted file");
    assert!(
        !raw_bytes
            .windows(secret_text.len())
            .any(|w| w == secret_text.as_bytes()),
        "plaintext clipboard text must NEVER appear on disk"
    );
    assert!(
        !raw_bytes.windows(8).any(|w| w == b"\x89PNG\r\n\x1a\n"),
        "raw PNG bytes must NEVER appear unencrypted on disk"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let store_mode = fs::metadata(&store_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(store_mode, 0o600);
        let key_mode = fs::metadata(key_dir.join("tdd.clip.key"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(key_mode, 0o600);
    }

    // Reopen and verify exact decryption.
    {
        let mut reopened =
            PersistentClipboardStore::open_file_key_only(&store_path, &key_dir, "tdd", cfg)
                .expect("reopen encrypted store");
        let entries = reopened.entries_at(1_700_000_020).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].payload, ClipboardPayload::Png(png));
        assert_eq!(entries[0].blake3_hash, png_hash);
        assert_eq!(
            entries[1].payload,
            ClipboardPayload::Text(secret_text.to_string())
        );
    }

    // Tampering with ciphertext on disk must fail AEAD verification.
    let mut tampered = fs::read(&store_path).unwrap();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xFF;
    fs::write(&store_path, &tampered).unwrap();
    assert!(
        PersistentClipboardStore::open_file_key_only(&store_path, &key_dir, "tdd", cfg).is_err(),
        "tampered ciphertext must fail authentication"
    );
}

#[test]
fn persistent_clipboard_blocks_concealed_and_otp_entries_and_purges_expired_ttl() {
    assert!(ClipboardHistoryConfig::new(MIN_HISTORY_TTL_SECS - 1, 10).is_err());
    assert!(ClipboardHistoryConfig::new(MAX_HISTORY_TTL_SECS + 1, 10).is_err());
    let cfg = ClipboardHistoryConfig::new(MIN_HISTORY_TTL_SECS, 2).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("history.enc");
    let key_dir = dir.path().join("keys");
    let mut store =
        PersistentClipboardStore::open_file_key_only(&store_path, &key_dir, "ttl", cfg).unwrap();

    // Concealed MIME & 2FA OTP items must NEVER be persisted.
    assert!(
        store
            .record_at(
                ClipboardPayload::Text("hunter2-pw".into()),
                ClipboardItemSensitivity {
                    concealed: false,
                    mime_types: &["text/plain", "x-kde-passwordManagerHint"],
                    otp_extracted: false,
                },
                false,
                1_000,
            )
            .is_err()
    );
    assert!(
        store
            .record_at(
                ClipboardPayload::Text("bw-secret".into()),
                ClipboardItemSensitivity {
                    concealed: true,
                    mime_types: &[],
                    otp_extracted: false,
                },
                false,
                1_000,
            )
            .is_err()
    );
    assert!(
        store
            .record_at(
                ClipboardPayload::Text("849201".into()),
                ClipboardItemSensitivity {
                    concealed: false,
                    mime_types: &["text/plain"],
                    otp_extracted: true,
                },
                false,
                1_000,
            )
            .is_err()
    );
    assert_eq!(store.entries_at(1_000).unwrap(), []);

    // Record 3 entries with max_entries=2; oldest is evicted.
    store
        .record_at(
            ClipboardPayload::Text("one".into()),
            ClipboardItemSensitivity::default(),
            false,
            1_000,
        )
        .unwrap();
    store
        .record_at(
            ClipboardPayload::Text("two".into()),
            ClipboardItemSensitivity::default(),
            false,
            2_000,
        )
        .unwrap();
    store
        .record_at(
            ClipboardPayload::Text("three".into()),
            ClipboardItemSensitivity::default(),
            false,
            MIN_HISTORY_TTL_SECS + 1_500,
        )
        .unwrap();

    let live = store.entries_at(MIN_HISTORY_TTL_SECS + 2_001).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].payload, ClipboardPayload::Text("three".into()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&store_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            PersistentClipboardStore::open_file_key_only(&store_path, &key_dir, "ttl", cfg)
                .is_err(),
            "store file permissions wider than 0600 must be rejected"
        );
    }
}

#[test]
fn clipboard_png_encode_decode_chunk_reassemble_and_reject_corrupt() {
    let mut rgba = Vec::with_capacity(64 * 32 * 4);
    for y in 0..32u8 {
        for x in 0..64u8 {
            rgba.extend_from_slice(&[x.wrapping_mul(4), y.wrapping_mul(8), 0x7A, 0xFF]);
        }
    }
    let png = encode_rgba_to_png(64, 32, &rgba).expect("encode PNG");
    let decoded = validate_and_decode_png(&png).expect("decode PNG");
    assert_eq!((decoded.width, decoded.height), (64, 32));
    assert_eq!(decoded.rgba, rgba);

    let mut chunks = chunk_clipboard_png(42, &png).expect("chunk PNG");
    chunks.reverse();
    let reassembled = reassemble_clipboard_png(
        &chunks,
        u32::try_from(png.len()).unwrap(),
        decoded.blake3_hash,
    )
    .expect("reassemble PNG");
    assert_eq!(reassembled, png);

    assert!(validate_and_decode_png(b"not-a-png").is_err());
    assert!(validate_and_decode_png(&png[..png.len() / 2]).is_err());
    let too_big = vec![0x89_u8; MAX_CLIPBOARD_IMAGE_BYTES + 1];
    assert!(validate_and_decode_png(&too_big).is_err());
}

#[test]
fn shell_hooks_generate_install_remove_and_reject_injection() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("konnext");
    fs::write(&exe, b"#!/bin/sh\n").unwrap();

    let sample_a = dir.path().join("report 2026 $(whoami).txt");
    let sample_b = dir.path().join("notes; rm -rf.md");
    fs::write(&sample_a, b"a").unwrap();
    fs::write(&sample_b, b"b").unwrap();

    let validated = validate_send_paths(&[sample_a.clone(), sample_b.clone()]).unwrap();
    assert_eq!(validated.len(), 2);

    let argv = build_send_argv(
        &exe,
        Some("deadbeef"),
        &[sample_a.clone(), sample_b.clone()],
    )
    .expect("build strict argv");
    assert_eq!(argv[0], fs::canonicalize(&exe).unwrap().as_os_str());
    assert_eq!(argv[1], "--send");
    assert_eq!(argv[2], "--peer");
    assert_eq!(argv[3], "deadbeef");
    assert_eq!(argv[4], "--");
    assert_eq!(argv[5], fs::canonicalize(&sample_a).unwrap().as_os_str());
    assert_eq!(argv[6], fs::canonicalize(&sample_b).unwrap().as_os_str());

    // Reject NUL, missing files, and unsafe executable names.
    assert!(validate_send_paths(&[PathBuf::from("bad\0path")]).is_err());
    assert!(validate_send_paths(&[dir.path().join("does-not-exist")]).is_err());
    let evil_exe = dir.path().join("konnext;evil");
    fs::write(&evil_exe, b"x").unwrap();
    assert!(render_kde_service_menu(&evil_exe).is_err());
    assert!(render_nautilus_script(&evil_exe).is_err());

    let kde = render_kde_service_menu(&exe).unwrap();
    assert!(kde.contains("--send -- %F"));

    let nautilus = render_nautilus_script(&exe).unwrap();
    assert!(nautilus.contains("--send -- \"$@\""));
    assert!(nautilus.starts_with("#!/bin/sh\n"));

    let (info_plist, wflow) = render_macos_workflow_plists(&exe).unwrap();
    assert!(info_plist.contains("Send with Konnext"));
    assert!(wflow.contains("<key>inputMethod</key>"));
    assert!(wflow.contains("<integer>1</integer>"));
    assert!(wflow.contains("--send -- \"$@\""));

    let win_cmd = render_windows_registry_command(&exe).unwrap();
    assert!(win_cmd.ends_with(" --send -- \"%1\""));

    let hook_paths = ShellHookPaths::in_root(dir.path());
    install_user_hooks_at(&exe, &hook_paths).expect("install user hooks");
    assert!(hook_paths.kde_service_menu_file.is_file());
    assert!(hook_paths.nautilus_script_file.is_file());
    assert!(
        hook_paths
            .macos_workflow_dir
            .join("Contents/Info.plist")
            .is_file()
    );
    assert!(
        hook_paths
            .macos_workflow_dir
            .join("Contents/document.wflow")
            .is_file()
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&hook_paths.nautilus_script_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
    }

    remove_user_hooks_at(&hook_paths).expect("remove user hooks");
    assert!(!hook_paths.kde_service_menu_file.exists());
    assert!(!hook_paths.nautilus_script_file.exists());
    assert!(!hook_paths.macos_workflow_dir.exists());
}

#[test]
fn ssh_config_writes_updates_preserves_other_hosts_and_removes_idempotently() {
    let dir = tempfile::tempdir().unwrap();
    let ssh_dir = dir.path().join(".ssh");
    fs::create_dir_all(&ssh_dir).unwrap();
    let cfg_path = ssh_dir.join("config");
    let key_path = ssh_dir.join("id_ed25519");
    fs::write(&key_path, b"dummy-private-key").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fs::write(&cfg_path, "Host github.com\n    User git\n").unwrap();

    let cfg1 = SshHostConfig {
        host_alias: "konnext".into(),
        host_ip: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
        port: 2222,
        user: "alice".into(),
        identity_file: Some(key_path.clone()),
        allow_tailscale_cgnat: false,
    };
    upsert_ssh_config(&cfg_path, &cfg1).expect("insert konnext ssh block");

    let cfg2 = SshHostConfig {
        host_ip: IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1)),
        port: 2200,
        ..cfg1
    };
    upsert_ssh_config(&cfg_path, &cfg2).expect("idempotent update");

    let text = fs::read_to_string(&cfg_path).unwrap();
    assert!(text.contains("Host github.com\n    User git"));
    assert_eq!(text.matches("Host konnext").count(), 1);
    assert!(text.contains("HostName fd00::1"));
    assert!(text.contains("Port 2200"));
    assert!(!text.contains("192.168.1.50"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    assert!(remove_ssh_config(&cfg_path).expect("remove managed block"));
    assert!(!remove_ssh_config(&cfg_path).expect("second remove is clean no-op"));
    let remaining = fs::read_to_string(&cfg_path).unwrap();
    assert!(!remaining.contains("Host konnext"));
    assert!(remaining.contains("Host github.com\n    User git"));
}

#[test]
fn ssh_config_rejects_public_wan_insecure_key_and_option_injection() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("id_ed25519");
    fs::write(&key_path, b"dummy").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    let valid = SshHostConfig {
        host_alias: "konnext".into(),
        host_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 22,
        user: "bob".into(),
        identity_file: Some(key_path.clone()),
        allow_tailscale_cgnat: false,
    };
    assert!(render_managed_ssh_block(&valid).is_ok());

    for bad_ip in [
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888)),
    ] {
        let bad = SshHostConfig {
            host_ip: bad_ip,
            ..valid.clone()
        };
        assert!(
            render_managed_ssh_block(&bad).is_err(),
            "public/unspecified IP {bad_ip} must be rejected"
        );
    }

    assert!(
        render_managed_ssh_block(&SshHostConfig {
            port: 0,
            ..valid.clone()
        })
        .is_err()
    );

    for evil_user in [
        "bob\nProxyCommand calc.exe",
        "bob\rLocalCommand whoami",
        "bob;id",
        "ProxyCommand",
        "",
    ] {
        assert!(
            render_managed_ssh_block(&SshHostConfig {
                user: evil_user.into(),
                ..valid.clone()
            })
            .is_err()
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(render_managed_ssh_block(&valid).is_err());
    }
}
