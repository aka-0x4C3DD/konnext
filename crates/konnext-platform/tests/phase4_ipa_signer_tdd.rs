use std::collections::BTreeMap;

use konnext_platform::ipa_signer::{
    AppleSessionStore, AppleSigningSession, IPA_PROVISION_LIFETIME_SECS, IPA_REFRESH_LEAD_SECS,
    IpaAutoRefreshScheduler, IpaSigningRequest, ZipEntry, build_minimal_macho64,
    evaluate_ipa_provision_status, provision_needs_refresh, read_zip_archive,
    remaining_secs_until_expiry, sign_ipa, verify_ipa_signature, write_zip_archive,
};
use konnext_proto::identity::DeviceIdentity;
use tempfile::TempDir;
use zeroize::Zeroizing;

fn build_sample_ipa(bundle_id: &str, app_name: &str, exe_name: &str) -> Vec<u8> {
    let info_plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
           <key>CFBundleIdentifier</key>\n\
           <string>{bundle_id}</string>\n\
           <key>CFBundleDisplayName</key>\n\
           <string>{app_name}</string>\n\
           <key>CFBundleExecutable</key>\n\
           <string>{exe_name}</string>\n\
           <key>CFBundlePackageType</key>\n\
           <string>APPL</string>\n\
         </dict>\n\
         </plist>\n"
    );
    let macho = build_minimal_macho64(b"\x00\x00\x80\xd2\xc0\x03\x5f\xd6");
    let entries = vec![
        ZipEntry {
            name: format!("Payload/{app_name}.app/Info.plist"),
            data: info_plist.into_bytes(),
            unix_mode: 0o100_644,
            compress: true,
        },
        ZipEntry {
            name: format!("Payload/{app_name}.app/{exe_name}"),
            data: macho,
            unix_mode: 0o100_755,
            compress: false,
        },
        ZipEntry {
            name: format!("Payload/{app_name}.app/Assets/icon.bin"),
            data: vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x01, 0x02],
            unix_mode: 0o100_644,
            compress: true,
        },
    ];
    write_zip_archive(&entries).expect("write sample ipa zip")
}

#[test]
fn ipa_zip_rejects_traversal_absolute_and_symlink_entries() {
    for bad_name in [
        "../evil.txt",
        "Payload/../../etc/passwd",
        "/abs/path.txt",
        "Payload\\evil.txt",
    ] {
        let zip_bytes = write_zip_archive(&[ZipEntry {
            name: bad_name.to_string(),
            data: b"x".to_vec(),
            unix_mode: 0o100_644,
            compress: false,
        }])
        .unwrap_or_else(|_| {
            // Craft raw ZIP bytes when writer itself rejects unsafe names
            raw_single_entry_zip(bad_name, b"x", 0o100_644)
        });
        assert!(
            read_zip_archive(&zip_bytes).is_err(),
            "ZIP path '{bad_name}' must be rejected"
        );
    }

    let symlink_zip = raw_single_entry_zip("Payload/App.app/link", b"/etc/passwd", 0o120_777);
    assert!(
        read_zip_archive(&symlink_zip).is_err(),
        "ZIP symlink entry mode 0o120000 must be rejected"
    );
}

fn raw_single_entry_zip(name: &str, data: &[u8], unix_mode: u32) -> Vec<u8> {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    let crc32 = crc.sum();
    let name_b = name.as_bytes();
    let mut out = Vec::new();
    // Local file header
    out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&u16::try_from(name_b.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name_b);
    out.extend_from_slice(data);
    let cd_off = u32::try_from(out.len()).unwrap();
    // Central directory header
    out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    out.extend_from_slice(&0x031Eu16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&u16::try_from(name_b.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(unix_mode << 16).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(name_b);
    let cd_size = u32::try_from(out.len()).unwrap() - cd_off;
    // EOCD
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn ipa_sign_verify_and_tamper_detection_e2e() {
    let input_ipa = build_sample_ipa("org.konnext.Template", "Konnext", "Konnext");
    let signing_identity =
        DeviceIdentity::generate("Apple Dev Personal").expect("generate identity");
    let other = DeviceIdentity::generate("Wrong Signer").expect("other identity");
    let mobileprovision = b"<?xml version=\"1.0\"?><plist><dict><key>UUID</key><string>11111111-2222-3333-4444-555555555555</string></dict></plist>";

    let signed = sign_ipa(&IpaSigningRequest {
        ipa_bytes: &input_ipa,
        bundle_id: "org.konnext.Konnext.personal",
        display_name: "Konnext iOS",
        mobileprovision,
        identity: &signing_identity,
    })
    .expect("sign ipa");

    assert_eq!(signed.bundle_id, "org.konnext.Konnext.personal");
    assert_eq!(signed.display_name, "Konnext iOS");
    assert_eq!(signed.signer_fingerprint, signing_identity.fingerprint());
    assert!(signed.resource_count >= 3);

    let verified = verify_ipa_signature(&signed.ipa_bytes, Some(signing_identity.fingerprint()))
        .expect("verify signed ipa");
    assert_eq!(verified.bundle_id, "org.konnext.Konnext.personal");
    assert_eq!(verified.display_name, "Konnext iOS");
    assert_eq!(verified.signer_fingerprint, signing_identity.fingerprint());
    assert_eq!(verified.code_directory_sha256, signed.code_directory_sha256);

    // Wrong expected signer rejected
    assert!(verify_ipa_signature(&signed.ipa_bytes, Some(other.fingerprint())).is_err());

    // Check entries inside signed ZIP
    let entries: BTreeMap<String, Vec<u8>> = read_zip_archive(&signed.ipa_bytes)
        .unwrap()
        .into_iter()
        .map(|e| (e.name, e.data))
        .collect();
    let info_xml = std::str::from_utf8(&entries["Payload/Konnext.app/Info.plist"]).unwrap();
    assert!(info_xml.contains("org.konnext.Konnext.personal"));
    assert!(info_xml.contains("Konnext iOS"));
    assert_eq!(
        entries["Payload/Konnext.app/embedded.mobileprovision"],
        mobileprovision
    );
    let code_res_xml =
        std::str::from_utf8(&entries["Payload/Konnext.app/_CodeSignature/CodeResources"]).unwrap();
    assert!(code_res_xml.contains("<key>files2</key>"));
    assert!(code_res_xml.contains("<key>hash2</key>"));

    // Tamper a byte in CodeResources -> verification must catch!
    let mut tampered_cr: Vec<ZipEntry> = read_zip_archive(&signed.ipa_bytes).unwrap();
    for entry in &mut tampered_cr {
        if entry.name.ends_with("_CodeSignature/CodeResources") {
            entry.data.push(b' ');
        }
    }
    let tampered_cr_ipa = write_zip_archive(&tampered_cr).unwrap();
    assert!(
        verify_ipa_signature(&tampered_cr_ipa, Some(signing_identity.fingerprint())).is_err(),
        "tampering CodeResources must fail CodeDirectory special-slot hash check"
    );

    // Tamper a byte in resource asset -> verification must catch!
    let mut tampered_asset: Vec<ZipEntry> = read_zip_archive(&signed.ipa_bytes).unwrap();
    for entry in &mut tampered_asset {
        if entry.name.ends_with("Assets/icon.bin") {
            entry.data[0] ^= 0xFF;
        }
    }
    let tampered_asset_ipa = write_zip_archive(&tampered_asset).unwrap();
    assert!(
        verify_ipa_signature(&tampered_asset_ipa, Some(signing_identity.fingerprint())).is_err(),
        "tampering resource asset must fail CodeResources hash2 check"
    );

    // Tamper a byte in Mach-O executable code -> verification must catch!
    let mut tampered_macho: Vec<ZipEntry> = read_zip_archive(&signed.ipa_bytes).unwrap();
    for entry in &mut tampered_macho {
        if entry.name == "Payload/Konnext.app/Konnext" {
            let mid = entry.data.len() / 2;
            entry.data[mid] ^= 0x01;
        }
    }
    let tampered_macho_ipa = write_zip_archive(&tampered_macho).unwrap();
    assert!(
        verify_ipa_signature(&tampered_macho_ipa, Some(signing_identity.fingerprint())).is_err(),
        "tampering Mach-O payload must fail CodeDirectory page hash check"
    );
}

#[test]
fn apple_session_redaction_keystore_file_and_seven_day_refresh_math() {
    let dir = TempDir::new().unwrap();
    let created = 1_750_000_000u64;
    let session = AppleSigningSession {
        apple_id_email: "dev@example.com".to_string(),
        team_id: "ABCDE12345".to_string(),
        anisette_machine_id: Zeroizing::new("anisette-machine-secret-99".to_string()),
        anisette_one_time_password: Zeroizing::new("otp-secret-42".to_string()),
        auth_token: Zeroizing::new("apple-id-token-super-secret".to_string()),
        created_at_epoch_secs: created,
        expires_at_epoch_secs: created + IPA_PROVISION_LIFETIME_SECS,
    };
    let dbg = format!("{session:?}");
    assert!(!dbg.contains("dev@example.com"));
    assert!(!dbg.contains("anisette-machine-secret-99"));
    assert!(!dbg.contains("otp-secret-42"));
    assert!(!dbg.contains("apple-id-token-super-secret"));

    AppleSessionStore::save_file_only("iphone-test", dir.path(), &session).expect("save session");
    let loaded =
        AppleSessionStore::load_file_only("iphone-test", dir.path()).expect("load session");
    assert_eq!(loaded.apple_id_email, "dev@example.com");
    assert_eq!(loaded.team_id, "ABCDE12345");
    assert_eq!(loaded.auth_token.as_str(), "apple-id-token-super-secret");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.path().join("iphone-test.apple-session.json");
        let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 7-day expiry math: refresh triggers within 48h window (now >= expires_at - 48h)
    let expires_at = created + IPA_PROVISION_LIFETIME_SECS;
    assert!(!provision_needs_refresh(created, expires_at));
    assert!(!provision_needs_refresh(
        expires_at - IPA_REFRESH_LEAD_SECS - 1,
        expires_at
    ));
    assert!(provision_needs_refresh(
        expires_at - IPA_REFRESH_LEAD_SECS,
        expires_at
    ));
    assert!(provision_needs_refresh(expires_at + 10, expires_at));
    assert_eq!(
        remaining_secs_until_expiry(created, expires_at),
        IPA_PROVISION_LIFETIME_SECS
    );
    assert_eq!(remaining_secs_until_expiry(expires_at + 5, expires_at), 0);

    let status = evaluate_ipa_provision_status(
        "org.konnext.Konnext",
        "Konnext",
        expires_at,
        true,
        true,
        created + 100,
    )
    .expect("valid IpaProvisionStatus");
    status.validate().expect("proto validate");
    assert!(status.signed_ready);
    assert!(status.auto_refresh_enabled);

    let mut scheduler = IpaAutoRefreshScheduler::new(status);
    let mut refreshed_count = 0u32;
    let did_refresh_early = scheduler
        .check_and_refresh(created + 3600, |_| {
            refreshed_count += 1;
            Ok(())
        })
        .unwrap();
    assert!(!did_refresh_early);
    assert_eq!(refreshed_count, 0);

    let due_time = expires_at - IPA_REFRESH_LEAD_SECS;
    let did_refresh_due = scheduler
        .check_and_refresh(due_time, |_| {
            refreshed_count += 1;
            Ok(())
        })
        .unwrap();
    assert!(did_refresh_due);
    assert_eq!(refreshed_count, 1);
    assert_eq!(
        scheduler.status().expires_at_epoch_secs,
        due_time + IPA_PROVISION_LIFETIME_SECS
    );

    AppleSessionStore::delete_file_only("iphone-test", dir.path()).expect("delete session");
    assert!(AppleSessionStore::load_file_only("iphone-test", dir.path()).is_err());
}

#[test]
fn ipa_info_plist_rejects_excessive_nesting_depth() {
    let mut nested = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <plist version=\"1.0\"><dict>\
         <key>CFBundleIdentifier</key><string>org.konnext.Deep</string>\
         <key>CFBundleDisplayName</key><string>Deep</string>\
         <key>CFBundleExecutable</key><string>Konnext</string>\
         <key>Deep</key>",
    );
    for _ in 0..80 {
        nested.push_str("<dict><key>k</key>");
    }
    nested.push_str("<string>leaf</string>");
    for _ in 0..80 {
        nested.push_str("</dict>");
    }
    nested.push_str("</dict></plist>");

    let macho = build_minimal_macho64(b"\x00\x00\x80\xd2\xc0\x03\x5f\xd6");
    let deep_ipa = write_zip_archive(&[
        ZipEntry {
            name: "Payload/Konnext.app/Info.plist".to_string(),
            data: nested.into_bytes(),
            unix_mode: 0o100_644,
            compress: true,
        },
        ZipEntry {
            name: "Payload/Konnext.app/Konnext".to_string(),
            data: macho,
            unix_mode: 0o100_755,
            compress: false,
        },
    ])
    .unwrap();
    let id = DeviceIdentity::generate("Deep Test").unwrap();
    assert!(
        sign_ipa(&IpaSigningRequest {
            ipa_bytes: &deep_ipa,
            bundle_id: "org.konnext.Konnext",
            display_name: "Konnext",
            mobileprovision: b"prov",
            identity: &id,
        })
        .is_err(),
        "deeply nested Info.plist must be rejected"
    );
}
