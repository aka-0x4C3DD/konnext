use konnext_platform::os_open::{
    MAX_OPEN_URL_BYTES, OpenTarget, ValidatedTarget, open_konnext_github_url, validate_open_target,
};
use konnext_proto::diagnostics::{IssueReportInput, IssueReportKind, build_github_issue_url};

#[test]
fn accepts_valid_percent_encoded_and_plus_issue_urls() {
    let url = "https://github.com/aka-0x4C3DD/konnext/issues/new?template=bug_report.yml&labels=bug&title=Wayland+pointer%20stuck&summary=%E4%B8%AD%E6%96%87&diagnostics=ok%21";
    let res = validate_open_target(OpenTarget::Url(url)).expect("valid encoded issue URL");
    assert_eq!(res, ValidatedTarget::Url(url.to_string()));

    let generated = build_github_issue_url(
        IssueReportKind::BugReport,
        &IssueReportInput {
            title: "Clipboard sync fails on Wayland".to_string(),
            summary: "Copy stops after suspend".to_string(),
            os_platform: "Linux".to_string(),
            konnext_version: "0.1.0".to_string(),
            diagnostics: "Engines: QUIC mTLS (:47900)\ntoken=secret_tok".to_string(),
        },
    );
    assert!(
        validate_open_target(OpenTarget::Url(&generated)).is_ok(),
        "generated URL failed os_open validation: {generated}"
    );

    let boundary = format!(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?x={}",
        "a".repeat(
            MAX_OPEN_URL_BYTES - "https://github.com/aka-0x4C3DD/konnext/issues/new?x=".len()
        )
    );
    assert_eq!(boundary.len(), MAX_OPEN_URL_BYTES);
    assert!(validate_open_target(OpenTarget::Url(&boundary)).is_ok());
}

#[test]
fn rejects_malformed_percent_encoding_oversized_and_unsafe_urls() {
    let too_long = format!(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?x={}",
        "a".repeat(MAX_OPEN_URL_BYTES)
    );
    assert!(too_long.len() > MAX_OPEN_URL_BYTES);
    assert!(validate_open_target(OpenTarget::Url(&too_long)).is_err());

    for bad in [
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=100%",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=a%2",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=bad%XZ",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=bad%G1",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=space here",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=ctrl\nline",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=tab\there",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=<script>",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=\"quoted\"",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title='single'",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=`cmd`",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=a;b",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=a|b",
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title=a\\b",
        "https://github.com/aka-0x4C3DD/konnext.evil.com/issues/new",
        "https://github.com/aka-0x4C3DD/konnext/../../evil/repo",
        "https://github.com/aka-0x4C3DD/konnext/%2e%2e/evil/repo",
        "https://evil.example/issues/new",
    ] {
        assert!(
            validate_open_target(OpenTarget::Url(bad)).is_err(),
            "expected rejection for unsafe URL: {bad}"
        );
        assert!(
            open_konnext_github_url(bad).is_err(),
            "open_konnext_github_url must reject before spawning: {bad}"
        );
    }
}
