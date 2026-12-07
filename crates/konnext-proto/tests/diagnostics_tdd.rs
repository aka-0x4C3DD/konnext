use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use konnext_proto::diagnostics::{
    DiagnosticExportError, GITHUB_ISSUES_NEW_BASE, IssueReportInput, IssueReportKind,
    IssueUrlError, MAX_GITHUB_ISSUE_URL_BYTES, REDACTED_BUNDLE_FILENAME, build_github_issue_url,
    export_redacted_diagnostic_bundle, percent_encode_rfc3986, redact_diagnostics,
    validate_github_issue_url,
};

struct TempSandbox {
    path: PathBuf,
}

impl TempSandbox {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path =
            std::env::temp_dir().join(format!("konnext-{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp sandbox");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempSandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn redacts_pem_blocks_json_single_quotes_ampersands_and_all_secret_fields() {
    let raw = "\
2026-12-06 INFO SAS: 492817 paired peer\n\
2026-12-06 INFO verification code 731904 extracted\n\
2026-12-06 INFO -----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQ==\n-----END PRIVATE KEY-----\n\
2026-12-06 INFO -----BEGIN CERTIFICATE-----\nMIICertBodyBase64Value==\n-----END CERTIFICATE-----\n\
2026-12-06 INFO -----BEGIN PGP MESSAGE-----\nwcBMA secret pgp payload\n-----END PGP MESSAGE-----\n\
2026-12-06 DEBUG https://example.test/cb?token=abc_tok_123&next=1\n\
2026-12-06 DEBUG {\"auth_token\": \"json_tok_val\", \"api_key\":\"compact_api_key_99\", \"other\": \"keep_me\"}\n\
2026-12-06 DEBUG passphrase='my secret passphrase with spaces' clipboard_text=\"bank pw 123\" drop_text='single quoted drop'\n\
2026-12-06 DEBUG konnext://pair?fp=deadbeef&sas=492817&addr=10.0.0.5:47900 done\n\
2026-12-06 DEBUG Authorization: Bearer jwt_secret_payload_xyz next=ok\n\
2026-12-06 DEBUG cookie=session_cookie_val; session_key=sess_k_99; private_key=priv_k_88; psk=psk_val; spake2=spake_secret\n\
2026-12-06 DEBUG sms_body=\"Your OTP is 884422\" message_body='hello private msg' phone_number=+15558675309 caller_id=\"Alice Caller\"\n\
2026-12-06 DEBUG linux=/home/alice/.config mac=/Users/bob/Library win=C:\\Users\\charlie\\AppData\n\
2026-12-06 DEBUG iface mac=aa:bb:cc:dd:ee:ff alt=AA-BB-CC-DD-EE-FF email=alice.smith+work@example.com\n";

    let scrubbed = redact_diagnostics(raw);

    assert!(scrubbed.contains("[REDACTED_KEY]"), "{scrubbed}");
    assert!(scrubbed.contains("[REDACTED_PEM]"), "{scrubbed}");
    assert!(
        scrubbed.contains("token=[REDACTED_TOKEN]&next=1"),
        "expected & boundary preserved: {scrubbed}"
    );
    assert!(scrubbed.contains("\"other\": \"keep_me\""), "{scrubbed}");
    assert!(
        scrubbed.contains("konnext://pair?[REDACTED_PAIR_URI]"),
        "{scrubbed}"
    );
    assert!(scrubbed.contains("[REDACTED_USER]"), "{scrubbed}");
    assert!(scrubbed.contains("[REDACTED_MAC]"), "{scrubbed}");
    assert!(scrubbed.contains("[REDACTED_EMAIL]"), "{scrubbed}");

    for leaked in [
        "492817",
        "731904",
        "MIIEvQIBADANBgkqhkiG9w0BAQ==",
        "MIICertBodyBase64Value==",
        "secret pgp payload",
        "abc_tok_123",
        "json_tok_val",
        "compact_api_key_99",
        "my secret passphrase with spaces",
        "bank pw 123",
        "single quoted drop",
        "fp=deadbeef",
        "jwt_secret_payload_xyz",
        "session_cookie_val",
        "sess_k_99",
        "priv_k_88",
        "psk_val",
        "spake_secret",
        "Your OTP is 884422",
        "hello private msg",
        "+15558675309",
        "Alice Caller",
        "alice",
        "bob",
        "charlie",
        "aa:bb:cc:dd:ee:ff",
        "AA-BB-CC-DD-EE-FF",
        "alice.smith+work@example.com",
    ] {
        assert!(
            !scrubbed.contains(leaked),
            "secret/PII `{leaked}` leaked in redacted output:\n{scrubbed}"
        );
    }

    // Idempotence: redacting an already-redacted output does not corrupt tags or leak data.
    assert_eq!(redact_diagnostics(&scrubbed), scrubbed);
}

#[test]
fn redacts_inline_pem_spaced_sas_pair_slash_and_preserves_benign_hostnames() {
    let raw = "host=kansas:47900 peer=knx-0123456789abcdef inline=-----BEGIN TOKEN-----abc123-----END TOKEN----- sas: 619 304 sha256=ab123456cd konnext://pair/secret?sas=123456 if(token==foo) ok=1";
    let scrubbed = redact_diagnostics(raw);
    assert!(scrubbed.contains("host=kansas:47900"), "{scrubbed}");
    assert!(scrubbed.contains("knx-0123456789abcdef"), "{scrubbed}");
    assert!(scrubbed.contains("[REDACTED_PEM]"), "{scrubbed}");
    assert!(scrubbed.contains("sas: [REDACTED_SAS]"), "{scrubbed}");
    assert!(scrubbed.contains("sha256=ab123456cd"), "{scrubbed}");
    assert!(
        scrubbed.contains("konnext://pair/[REDACTED_PAIR_URI]"),
        "{scrubbed}"
    );
    assert!(scrubbed.contains("if(token==foo)"), "{scrubbed}");
    assert!(!scrubbed.contains("abc123"), "{scrubbed}");
    assert!(!scrubbed.contains("619 304"), "{scrubbed}");
    assert!(!scrubbed.contains("304"), "{scrubbed}");
    assert!(
        validate_github_issue_url("https://evil.example/aka-0x4C3DD/konnext/issues/new").is_err()
    );
    assert!(matches!(
        validate_github_issue_url("https://github.com/aka-0x4C3DD/konnext/issues/new?title=%ZZ"),
        Err(IssueUrlError::InvalidPercentEncoding)
    ));
}

#[test]
fn issue_url_builder_percent_encodes_redacts_and_bounds_length() {
    let encoded = percent_encode_rfc3986("Hello World! a-b_c.d~e/f?g=h&i=j\nUTF8:中文");
    assert_eq!(
        encoded,
        "Hello%20World%21%20a-b_c.d~e%2Ff%3Fg%3Dh%26i%3Dj%0AUTF8%3A%E4%B8%AD%E6%96%87"
    );

    let huge_diag = format!(
        "token=super_secret_tok /home/alice/logs\n{}",
        "日志条目内容 ".repeat(1500)
    );
    let input = IssueReportInput {
        title: "Crash with token=title_secret_99 and C:\\Users\\alice".to_string(),
        summary: "Summary email=alice@example.com".to_string(),
        os_platform: "Linux".to_string(),
        konnext_version: "0.1.0".to_string(),
        diagnostics: huge_diag,
    };

    let bug_url = build_github_issue_url(IssueReportKind::BugReport, &input);
    assert!(bug_url.starts_with(GITHUB_ISSUES_NEW_BASE), "{bug_url}");
    assert!(bug_url.contains("template=bug_report.yml"), "{bug_url}");
    assert!(bug_url.contains("labels=bug"), "{bug_url}");
    assert!(bug_url.contains("os_platform=Linux"), "{bug_url}");
    assert!(bug_url.contains("konnext_version=0.1.0"), "{bug_url}");
    assert!(
        bug_url.contains("konnext-diagnostics-redacted.txt"),
        "{bug_url}"
    );
    assert!(
        bug_url.len() <= MAX_GITHUB_ISSUE_URL_BYTES,
        "URL exceeded 6144 bytes: {}",
        bug_url.len()
    );
    for leaked in [
        "super_secret_tok",
        "title_secret_99",
        "alice",
        "example.com",
    ] {
        assert!(
            !bug_url.contains(leaked),
            "URL leaked `{leaked}`: {bug_url}"
        );
    }
    // Every % triplet must be valid %XX hex and all chars URI-safe.
    let bytes = bug_url.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            assert!(i + 2 < bytes.len(), "truncated % in {bug_url}");
            assert!(bytes[i + 1].is_ascii_hexdigit());
            assert!(bytes[i + 2].is_ascii_hexdigit());
            i += 3;
        } else {
            let b = bytes[i];
            assert!(
                b.is_ascii_alphanumeric()
                    || matches!(
                        b,
                        b'-' | b'.' | b'_' | b'~' | b':' | b'/' | b'?' | b'=' | b'&' | b'#'
                    ),
                "disallowed byte {:?} in {bug_url}",
                b as char
            );
            i += 1;
        }
    }

    let fb_url = build_github_issue_url(IssueReportKind::Feedback, &input);
    assert!(fb_url.contains("template=feature_request.yml"), "{fb_url}");
    assert!(fb_url.contains("labels=enhancement"), "{fb_url}");
    assert!(fb_url.len() <= MAX_GITHUB_ISSUE_URL_BYTES);
}

#[test]
fn diagnostic_bundle_export_requires_consent_rejects_traversal_and_symlinks_and_writes_0600() {
    let sandbox = TempSandbox::new("diag-export");
    let exports_dir = sandbox.path().join("exports");

    // 1. Consent gate must reject before touching disk.
    let err = export_redacted_diagnostic_bundle(
        &exports_dir,
        REDACTED_BUNDLE_FILENAME,
        false,
        "Engines: QUIC",
        Some("token=secret_1"),
    )
    .expect_err("must require explicit user consent");
    assert!(matches!(err, DiagnosticExportError::ConsentRequired));
    assert!(!exports_dir.exists(), "must not create dir without consent");

    // 2. Reject invalid filenames (traversal / separators / empty / NUL).
    for bad in [
        "",
        ".",
        "..",
        "../escape.txt",
        "a/b.txt",
        "a\\b.txt",
        "a\0b.txt",
    ] {
        let res = export_redacted_diagnostic_bundle(&exports_dir, bad, true, "Engines: QUIC", None);
        assert!(
            matches!(res, Err(DiagnosticExportError::InvalidFileName(_))),
            "expected InvalidFileName for `{bad}`, got {res:?}"
        );
    }

    // 3. Successful consented export creates 0700 dir + 0600 redacted file and removes temp files.
    let out_path = export_redacted_diagnostic_bundle(
        &exports_dir,
        REDACTED_BUNDLE_FILENAME,
        true,
        "Engines: QUIC\nclipboard_text=\"secret_clip\"",
        Some("2026-12-06 INFO SAS: 492817 /home/alice/secret.key\nAuthorization: Bearer top_secret_jwt"),
    )
    .expect("consented export should succeed");

    assert_eq!(out_path, exports_dir.join(REDACTED_BUNDLE_FILENAME));
    let written = fs::read_to_string(&out_path).expect("read exported bundle");
    assert!(written.contains("Engines: QUIC"), "{written}");
    assert!(written.contains("[REDACTED_CONTENT]"), "{written}");
    assert!(written.contains("[REDACTED_SAS]"), "{written}");
    assert!(written.contains("[REDACTED_USER]"), "{written}");
    assert!(written.contains("[REDACTED_TOKEN]"), "{written}");
    for secret in ["secret_clip", "492817", "alice", "top_secret_jwt"] {
        assert!(!written.contains(secret), "bundle leaked `{secret}`");
    }

    let entries: HashSet<String> = fs::read_dir(&exports_dir)
        .expect("read exports dir")
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    assert_eq!(entries.len(), 1);
    assert!(entries.contains(REDACTED_BUNDLE_FILENAME));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = fs::metadata(&exports_dir).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(&out_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    // 4. Reject existing symlink at destination file or parent dir.
    #[cfg(unix)]
    {
        let target = sandbox.path().join("outside-target.txt");
        fs::write(&target, "preserve-me").unwrap();

        let symlink_file = exports_dir.join("sym-bundle.txt");
        std::os::unix::fs::symlink(&target, &symlink_file).unwrap();
        let err =
            export_redacted_diagnostic_bundle(&exports_dir, "sym-bundle.txt", true, "report", None)
                .expect_err("must reject symlink destination file");
        assert!(matches!(err, DiagnosticExportError::SymlinkRejected(_)));
        assert_eq!(fs::read_to_string(&target).unwrap(), "preserve-me");

        let real_dir = sandbox.path().join("real-dir");
        fs::create_dir_all(&real_dir).unwrap();
        let sym_dir = sandbox.path().join("sym-exports");
        std::os::unix::fs::symlink(&real_dir, &sym_dir).unwrap();
        let err = export_redacted_diagnostic_bundle(
            &sym_dir,
            REDACTED_BUNDLE_FILENAME,
            true,
            "report",
            None,
        )
        .expect_err("must reject symlink parent dir");
        assert!(matches!(err, DiagnosticExportError::SymlinkRejected(_)));
    }
}

#[test]
fn redacts_phase4_tokens_passwords_smb_urls_and_iphone_udids_idempotently() {
    let raw = "\
2026-12-07 DEBUG smb_password=smb_secret_pw1 obs_password=\"obs pass 22\" \
apple_id_token='apple_tok_xyz' anisette_token=anisette_abc_99 \
konnextd_token=daemon_tok_777 live_edit_token=\"live_edit_888\"\n\
2026-12-07 DEBUG {\"smb_password\": \"json_smb_pw\", \"live_edit_token\": \"json_live_tok\"}\n\
2026-12-07 DEBUG mount url=smb://alice:s3cr3tPass@nas.local/SharedDocs \
uppercase=SMB://bob:pw99@10.0.0.9/media clean=smb://files.local/public\n\
2026-12-07 DEBUG iphone usb attach udid=00008110001234567890001e \
alt=\"udid\": \"00008110-001234567890001E\"\n";

    let scrubbed = redact_diagnostics(raw);

    assert!(
        scrubbed.contains("smb_password=[REDACTED_SECRET]"),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("obs_password=[REDACTED_SECRET]"),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("apple_id_token=[REDACTED_TOKEN]"),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("anisette_token=[REDACTED_TOKEN]"),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("konnextd_token=[REDACTED_TOKEN]"),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("live_edit_token=[REDACTED_TOKEN]"),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("\"smb_password\": \"[REDACTED_SECRET]\""),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("\"live_edit_token\": \"[REDACTED_TOKEN]\""),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("smb://[REDACTED]@nas.local/SharedDocs"),
        "{scrubbed}"
    );
    assert!(
        scrubbed.contains("SMB://[REDACTED]@10.0.0.9/media"),
        "{scrubbed}"
    );
    assert!(scrubbed.contains("smb://files.local/public"), "{scrubbed}");
    assert!(scrubbed.contains("udid=[REDACTED-UDID]"), "{scrubbed}");
    assert!(
        scrubbed.contains("\"udid\": \"[REDACTED-UDID]\""),
        "{scrubbed}"
    );

    for leaked in [
        "smb_secret_pw1",
        "obs pass 22",
        "json_smb_pw",
        "json_live_tok",
        "apple_tok_xyz",
        "anisette_abc_99",
        "daemon_tok_777",
        "live_edit_888",
        "alice:s3cr3tPass",
        "s3cr3tPass",
        "bob:pw99",
        "00008110001234567890001e",
        "00008110-001234567890001E",
    ] {
        assert!(
            !scrubbed.contains(leaked),
            "Phase 4 secret `{leaked}` leaked:\n{scrubbed}"
        );
    }

    assert_eq!(redact_diagnostics(&scrubbed), scrubbed);
}
