use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const GITHUB_ISSUES_NEW_BASE: &str = "https://github.com/aka-0x4C3DD/konnext/issues/new";
pub const MAX_GITHUB_ISSUE_URL_BYTES: usize = 6144;
pub const REDACTED_BUNDLE_FILENAME: &str = "konnext-diagnostics-redacted.txt";

const MANUAL_ATTACH_REMINDER: &str = "Note: Secrets and local user paths were redacted. If needed, attach your exported konnext-diagnostics-redacted.txt file manually.";
const TRUNCATED_SUFFIX: &str = "\n... [truncated]";

static EXPORT_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueReportKind {
    BugReport,
    Feedback,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueReportInput {
    pub title: String,
    pub summary: String,
    pub os_platform: String,
    pub konnext_version: String,
    pub diagnostics: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueUrlError {
    LengthOutOfBounds(usize),
    InvalidPrefix,
    DisallowedChar,
    InvalidPercentEncoding,
}

impl fmt::Display for IssueUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LengthOutOfBounds(len) => {
                write!(
                    f,
                    "issue URL length {len} outside 1..={MAX_GITHUB_ISSUE_URL_BYTES}"
                )
            }
            Self::InvalidPrefix => {
                write!(f, "issue URL must target {GITHUB_ISSUES_NEW_BASE}")
            }
            Self::DisallowedChar => f.write_str("issue URL contains disallowed characters"),
            Self::InvalidPercentEncoding => {
                f.write_str("issue URL contains malformed %XX percent-encoding")
            }
        }
    }
}

impl std::error::Error for IssueUrlError {}

#[derive(Debug)]
pub enum DiagnosticExportError {
    ConsentRequired,
    InvalidFileName(String),
    SymlinkRejected(PathBuf),
    Io(io::Error),
}

impl fmt::Display for DiagnosticExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConsentRequired => {
                f.write_str("explicit user consent is required before exporting diagnostic logs")
            }
            Self::InvalidFileName(name) => write!(f, "invalid diagnostic bundle filename: {name}"),
            Self::SymlinkRejected(path) => {
                write!(
                    f,
                    "refusing diagnostic export through symlink path: {}",
                    path.display()
                )
            }
            Self::Io(err) => write!(f, "diagnostic export I/O error: {err}"),
        }
    }
}

impl std::error::Error for DiagnosticExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::ConsentRequired | Self::InvalidFileName(_) | Self::SymlinkRejected(_) => None,
        }
    }
}

impl From<io::Error> for DiagnosticExportError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

#[must_use]
pub const fn default_os_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else {
        "Linux"
    }
}

#[must_use]
pub fn percent_encode_rfc3986(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        push_rfc3986_byte(&mut out, byte);
    }
    out
}

fn push_rfc3986_byte(out: &mut String, byte: u8) {
    if is_rfc3986_unreserved(byte) {
        out.push(char::from(byte));
    } else {
        let _ = write!(out, "%{byte:02X}");
    }
}

const fn is_rfc3986_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
}

fn encoded_char_len(ch: char) -> usize {
    let mut buf = [0u8; 4];
    let bytes = ch.encode_utf8(&mut buf).as_bytes();
    bytes
        .iter()
        .map(|&b| if is_rfc3986_unreserved(b) { 1 } else { 3 })
        .sum()
}

fn encode_within_budget(input: &str, max_encoded_bytes: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in input.chars() {
        let cost = encoded_char_len(ch);
        if used + cost > max_encoded_bytes {
            break;
        }
        let mut buf = [0u8; 4];
        for &byte in ch.encode_utf8(&mut buf).as_bytes() {
            push_rfc3986_byte(&mut out, byte);
        }
        used += cost;
    }
    out
}

fn sanitize_single_line_field(raw: &str) -> String {
    let scrubbed = redact_diagnostics(raw);
    let mut out = String::with_capacity(scrubbed.len());
    for ch in scrubbed.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

#[must_use]
pub fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    &raw[..end]
}

/// Validate that a `GitHub` `issues/new` URL strictly targets the Konnext repo,
/// stays within `6144` bytes, uses only safe URI characters, and has valid `%XX`
/// percent-encoding triplets.
pub fn validate_github_issue_url(url: &str) -> Result<String, IssueUrlError> {
    if url.is_empty() || url.len() > MAX_GITHUB_ISSUE_URL_BYTES {
        return Err(IssueUrlError::LengthOutOfBounds(url.len()));
    }
    let suffix = url
        .strip_prefix(GITHUB_ISSUES_NEW_BASE)
        .ok_or(IssueUrlError::InvalidPrefix)?;
    if !suffix.is_empty() && !suffix.starts_with('?') {
        return Err(IssueUrlError::InvalidPrefix);
    }
    let bytes = url.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let allowed = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'.' | b'_' | b'~' | b':' | b'/' | b'?' | b'=' | b'&' | b'+' | b'#' | b'%'
            );
        if !allowed {
            return Err(IssueUrlError::DisallowedChar);
        }
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err(IssueUrlError::InvalidPercentEncoding);
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(url.to_string())
}

#[must_use]
pub fn build_github_issue_url(kind: IssueReportKind, input: &IssueReportInput) -> String {
    let default_title = match kind {
        IssueReportKind::BugReport => "Bug report",
        IssueReportKind::Feedback => "Feature request / feedback",
    };
    let clean_title = sanitize_single_line_field(&input.title);
    let title = if clean_title.is_empty() {
        default_title.to_string()
    } else {
        clean_title
    };

    let clean_summary = sanitize_single_line_field(&input.summary);
    let summary = if clean_summary.is_empty() {
        title.clone()
    } else {
        clean_summary
    };

    let mut url = String::with_capacity(1024);
    url.push_str(GITHUB_ISSUES_NEW_BASE);
    match kind {
        IssueReportKind::BugReport => {
            url.push_str("?template=bug_report.yml&labels=bug");
        }
        IssueReportKind::Feedback => {
            url.push_str("?template=feature_request.yml&labels=enhancement");
        }
    }

    url.push_str("&title=");
    url.push_str(&encode_within_budget(&title, 240));
    url.push_str("&summary=");
    url.push_str(&encode_within_budget(&summary, 600));

    if kind == IssueReportKind::BugReport {
        let raw_os = if input.os_platform.trim().is_empty() {
            default_os_platform()
        } else {
            input.os_platform.trim()
        };
        let os_clean = sanitize_single_line_field(raw_os);
        url.push_str("&os_platform=");
        url.push_str(&encode_within_budget(&os_clean, 96));

        let raw_ver = if input.konnext_version.trim().is_empty() {
            env!("CARGO_PKG_VERSION")
        } else {
            input.konnext_version.trim()
        };
        let ver_clean = sanitize_single_line_field(raw_ver);
        url.push_str("&konnext_version=");
        url.push_str(&encode_within_budget(&ver_clean, 96));
    }

    url.push_str("&diagnostics=");
    let remaining = MAX_GITHUB_ISSUE_URL_BYTES.saturating_sub(url.len());
    let diag_redacted = redact_diagnostics(input.diagnostics.trim());
    let footer = if diag_redacted.is_empty() {
        MANUAL_ATTACH_REMINDER.to_string()
    } else {
        format!("\n\n{MANUAL_ATTACH_REMINDER}")
    };
    let encoded_footer = encode_within_budget(&footer, remaining);
    if diag_redacted.is_empty() {
        url.push_str(&encoded_footer);
        return url;
    }

    let body_budget = remaining.saturating_sub(encoded_footer.len());
    let encoded_body = encode_within_budget(&diag_redacted, body_budget);
    if encoded_body.len() < percent_encode_rfc3986(&diag_redacted).len() {
        let enc_trunc = percent_encode_rfc3986(TRUNCATED_SUFFIX);
        if body_budget > enc_trunc.len() {
            let trimmed_body = encode_within_budget(&diag_redacted, body_budget - enc_trunc.len());
            url.push_str(&trimmed_body);
            url.push_str(&enc_trunc);
        } else {
            url.push_str(&encoded_body);
        }
    } else {
        url.push_str(&encoded_body);
    }
    url.push_str(&encoded_footer);
    url
}

pub fn export_redacted_diagnostic_bundle(
    dest_dir: &Path,
    file_name: &str,
    user_consented: bool,
    report_body: &str,
    verbose_log_tail: Option<&str>,
) -> Result<PathBuf, DiagnosticExportError> {
    if !user_consented {
        return Err(DiagnosticExportError::ConsentRequired);
    }
    validate_export_file_name(file_name)?;
    reject_symlink_if_exists(dest_dir)?;

    if dest_dir.exists() && !dest_dir.is_dir() {
        return Err(DiagnosticExportError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "diagnostic export destination parent is not a directory",
        )));
    }
    fs::create_dir_all(dest_dir)?;
    #[cfg(unix)]
    set_owner_only_mode(dest_dir, 0o700)?;

    let dest_path = dest_dir.join(file_name);
    reject_symlink_if_exists(&dest_path)?;

    let bundle_content = assemble_redacted_bundle(report_body, verbose_log_tail);
    write_atomic_owner_only(&dest_path, dest_dir, bundle_content.as_bytes())?;
    Ok(dest_path)
}

fn validate_export_file_name(file_name: &str) -> Result<(), DiagnosticExportError> {
    if file_name.is_empty()
        || file_name == "."
        || file_name == ".."
        || file_name.contains("..")
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains('\0')
        || file_name.chars().any(char::is_control)
    {
        return Err(DiagnosticExportError::InvalidFileName(
            file_name.to_string(),
        ));
    }
    let mut comps = Path::new(file_name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(DiagnosticExportError::InvalidFileName(
            file_name.to_string(),
        )),
    }
}

fn reject_symlink_if_exists(path: &Path) -> Result<(), DiagnosticExportError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(DiagnosticExportError::SymlinkRejected(path.to_path_buf()))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(DiagnosticExportError::Io(err)),
    }
}

fn assemble_redacted_bundle(report_body: &str, verbose_log_tail: Option<&str>) -> String {
    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut raw = String::new();
    let _ = writeln!(raw, "Konnext Diagnostic Bundle (Redacted)");
    let _ = writeln!(raw, "Exported At (UTC epoch secs): {epoch_secs}");
    let _ = writeln!(
        raw,
        "Platform: {} ({})",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(raw, "Version: {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(raw);

    let trimmed_report = report_body.trim();
    if !trimmed_report.is_empty() {
        raw.push_str(trimmed_report);
        raw.push('\n');
    }
    if let Some(logs) = verbose_log_tail {
        let trimmed_logs = logs.trim();
        if !trimmed_logs.is_empty() {
            if !trimmed_report.is_empty() {
                raw.push('\n');
            }
            let _ = writeln!(raw, "Verbose Logs (Consented, Redacted):");
            raw.push_str(trimmed_logs);
            raw.push('\n');
        }
    }

    redact_diagnostics(&raw)
}

fn write_atomic_owner_only(
    dest_path: &Path,
    dest_dir: &Path,
    bytes: &[u8],
) -> Result<(), DiagnosticExportError> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());

    for _ in 0..16 {
        let seq = EXPORT_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dest_dir.join(format!(".konnext-diag-{pid}-{nanos}-{seq}.tmp"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = match opts.open(&tmp_path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(DiagnosticExportError::Io(err)),
        };

        let write_res = (|| -> io::Result<()> {
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);

        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(DiagnosticExportError::Io(err));
        }

        #[cfg(unix)]
        if let Err(err) = set_owner_only_mode(&tmp_path, 0o600) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        if let Err(err) = reject_symlink_if_exists(dest_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        if let Err(err) = fs::rename(&tmp_path, dest_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(DiagnosticExportError::Io(err));
        }
        return Ok(());
    }

    Err(DiagnosticExportError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary export file",
    )))
}

#[cfg(unix)]
fn set_owner_only_mode(path: &Path, mode: u32) -> Result<(), DiagnosticExportError> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[must_use]
pub fn redact_diagnostics(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_pem_block = false;
    for line in input.lines() {
        if in_pem_block {
            if has_pem_end_marker(line) {
                in_pem_block = false;
            }
            continue;
        }
        if let Some(tag) = starts_multiline_pem_block(line) {
            in_pem_block = true;
            out.push_str(tag);
            out.push('\n');
            continue;
        }
        let pem_scrubbed = scrub_inline_pem_blocks(line);
        let scrubbed = redact_line(&pem_scrubbed);
        out.push_str(&scrubbed);
        out.push('\n');
    }
    if !input.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

fn pem_tag(header: &str) -> &'static str {
    if header.contains("KEY") {
        "[REDACTED_KEY]"
    } else {
        "[REDACTED_PEM]"
    }
}

fn has_pem_end_marker(line: &str) -> bool {
    let Some(pos) = line.find("-----END ") else {
        return false;
    };
    line[pos + 9..].contains("-----")
}

fn starts_multiline_pem_block(line: &str) -> Option<&'static str> {
    let begin_pos = line.find("-----BEGIN ")?;
    let header_rest = &line[begin_pos + 11..];
    let header_close = header_rest.find("-----")?;
    let after_begin = &header_rest[header_close + 5..];
    if has_pem_end_marker(after_begin) {
        return None;
    }
    Some(pem_tag(&header_rest[..header_close]))
}

fn scrub_inline_pem_blocks(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut pos = 0usize;
    while let Some(rel_begin) = line[pos..].find("-----BEGIN ") {
        let begin_idx = pos + rel_begin;
        let after_begin_kw = &line[begin_idx + 11..];
        let Some(header_close) = after_begin_kw.find("-----") else {
            break;
        };
        let header = &after_begin_kw[..header_close];
        let payload_start = begin_idx + 11 + header_close + 5;
        let Some(rel_end) = line[payload_start..].find("-----END ") else {
            break;
        };
        let end_kw_start = payload_start + rel_end;
        let Some(end_close) = line[end_kw_start + 9..].find("-----") else {
            break;
        };
        out.push_str(&line[pos..begin_idx]);
        out.push_str(pem_tag(header));
        pos = end_kw_start + 9 + end_close + 5;
    }
    out.push_str(&line[pos..]);
    out
}

fn redact_line(line: &str) -> String {
    let mut current = scrub_pair_uris(line);
    current = scrub_smb_credentials(&current);
    for (key, tag) in [
        ("clipboard_text", "[REDACTED_CONTENT]"),
        ("message_body", "[REDACTED_CONTENT]"),
        ("shared_secret", "[REDACTED_SECRET]"),
        ("apple_id_token", "[REDACTED_TOKEN]"),
        ("anisette_token", "[REDACTED_TOKEN]"),
        ("konnextd_token", "[REDACTED_TOKEN]"),
        ("live_edit_token", "[REDACTED_TOKEN]"),
        ("smb_password", "[REDACTED_SECRET]"),
        ("obs_password", "[REDACTED_SECRET]"),
        ("phone_number", "[REDACTED_PHONE]"),
        ("session_key", "[REDACTED_SECRET]"),
        ("private_key", "[REDACTED_KEY]"),
        ("authorization", "[REDACTED_TOKEN]"),
        ("auth_token", "[REDACTED_TOKEN]"),
        ("passphrase", "[REDACTED_SECRET]"),
        ("drop_draft", "[REDACTED_CONTENT]"),
        ("clip_draft", "[REDACTED_CONTENT]"),
        ("drop_text", "[REDACTED_CONTENT]"),
        ("caller_id", "[REDACTED_PHONE]"),
        ("sms_body", "[REDACTED_CONTENT]"),
        ("password", "[REDACTED_SECRET]"),
        ("sas_code", "[REDACTED_SAS]"),
        ("api_key", "[REDACTED_TOKEN]"),
        ("secret", "[REDACTED_SECRET]"),
        ("cookie", "[REDACTED_TOKEN]"),
        ("spake2", "[REDACTED_SECRET]"),
        ("token", "[REDACTED_TOKEN]"),
        ("udid", "[REDACTED-UDID]"),
        ("psk", "[REDACTED_SECRET]"),
        ("sas", "[REDACTED_SAS]"),
        ("otp", "[REDACTED_OTP]"),
    ] {
        current = scrub_keyed_field(&current, key, tag);
    }
    current = scrub_bearer_tokens(&current);
    current = scrub_user_paths(&current);
    current = scrub_emails(&current);
    current = scrub_mac_addresses(&current);
    scrub_digit_secrets(&current)
}

fn scrub_smb_credentials(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let prefix = "smb://";
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(prefix) {
        let start = pos + rel;
        let auth_start = start + prefix.len();
        out.push_str(&input[pos..auth_start]);
        let after = &input[auth_start..];
        if after.starts_with("[REDACTED]@") {
            out.push_str("[REDACTED]@");
            pos = auth_start + "[REDACTED]@".len();
            continue;
        }
        let auth_len = after
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '/' | '"' | '\'' | ')' | ']' | '}' | ',' | ';' | '>' | '?' | '#'
                    )
            })
            .unwrap_or(after.len());
        let authority = &after[..auth_len];
        if let Some(at_idx) = authority.rfind('@') {
            out.push_str("[REDACTED]@");
            out.push_str(&authority[at_idx + 1..]);
        } else {
            out.push_str(authority);
        }
        pos = auth_start + auth_len;
    }
    out.push_str(&input[pos..]);
    out
}

fn scrub_pair_uris(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let prefix = "konnext://pair";
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(prefix) {
        let start = pos + rel;
        let sep_idx = start + prefix.len();
        let Some(sep) = input.as_bytes().get(sep_idx).copied() else {
            break;
        };
        if sep != b'?' && sep != b'/' {
            out.push_str(&input[pos..sep_idx]);
            pos = sep_idx;
            continue;
        }
        out.push_str(&input[pos..=sep_idx]);
        let after = &input[sep_idx + 1..];
        let consumed = if after.starts_with("[REDACTED_PAIR_URI]") {
            "[REDACTED_PAIR_URI]".len()
        } else {
            after
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '}' | ',' | ';' | '>')
                })
                .unwrap_or(after.len())
        };
        out.push_str("[REDACTED_PAIR_URI]");
        pos = sep_idx + 1 + consumed;
    }
    out.push_str(&input[pos..]);
    out
}

fn scrub_keyed_field(input: &str, key: &str, tag: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;
    let is_auth = key == "authorization";
    let is_sas = matches!(key, "sas" | "sas_code");

    while let Some(rel) = lower[pos..].find(key) {
        let match_start = pos + rel;
        let left_ok = match_start == 0
            || !input[..match_start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        let after_key_idx = match_start + key.len();
        if !left_ok {
            out.push_str(&input[pos..after_key_idx]);
            pos = after_key_idx;
            continue;
        }

        let after_key = &input[after_key_idx..];
        let quote_char = match_start
            .checked_sub(1)
            .and_then(|i| input.as_bytes().get(i).copied())
            .filter(|&b| b == b'"' || b == b'\'');

        if let Some(q) = quote_char
            && let Some((sep_len, val_start_rel)) = parse_quoted_key_colon(after_key, q)
        {
            out.push_str(&input[pos..after_key_idx + sep_len]);
            let val_rest = &after_key[val_start_rel..];
            let (consumed, was_quoted) = consume_field_value(val_rest, false, is_sas);
            if was_quoted {
                let quote_byte = val_rest.as_bytes()[0];
                out.push(char::from(quote_byte));
                out.push_str(tag);
                out.push(char::from(quote_byte));
            } else {
                out.push_str(tag);
            }
            pos = after_key_idx + val_start_rel + consumed;
            continue;
        }

        if let Some(sep) = after_key.bytes().next().filter(|&b| b == b'=' || b == b':')
            && !(sep == b'=' && after_key.as_bytes().get(1) == Some(&b'='))
        {
            out.push_str(&input[pos..=after_key_idx]);
            let rest = &after_key[1..];
            let ws_len = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            out.push_str(&rest[..ws_len]);
            let val_rest = &rest[ws_len..];
            let allow_auth_scheme = is_auth && sep == b':';
            let (consumed, _) = consume_field_value(val_rest, allow_auth_scheme, is_sas);
            out.push_str(tag);
            pos = after_key_idx + 1 + ws_len + consumed;
            continue;
        }

        out.push_str(&input[pos..after_key_idx]);
        pos = after_key_idx;
    }

    out.push_str(&input[pos..]);
    out
}

fn parse_quoted_key_colon(after_key: &str, quote: u8) -> Option<(usize, usize)> {
    let bytes = after_key.as_bytes();
    if bytes.first().copied() != Some(quote) {
        return None;
    }
    let mut idx = 1usize;
    while matches!(bytes.get(idx), Some(b' ' | b'\t')) {
        idx += 1;
    }
    if bytes.get(idx).copied() != Some(b':') {
        return None;
    }
    idx += 1;
    while matches!(bytes.get(idx), Some(b' ' | b'\t')) {
        idx += 1;
    }
    Some((idx, idx))
}

fn consume_field_value(
    val_rest: &str,
    allow_auth_scheme: bool,
    allow_spaced_sas: bool,
) -> (usize, bool) {
    if let Some(first_q) = val_rest.bytes().next().filter(|&b| b == b'"' || b == b'\'') {
        let consumed = consume_quoted_len(val_rest, first_q);
        return (consumed, true);
    }
    if (val_rest.starts_with("[REDACTED_") || val_rest.starts_with("[REDACTED-"))
        && let Some(end_bracket) = val_rest.find(']')
    {
        return (end_bracket + 1, false);
    }
    if allow_spaced_sas {
        let bytes = val_rest.as_bytes();
        if bytes.len() >= 7
            && bytes[0..3].iter().all(u8::is_ascii_digit)
            && bytes[3] == b' '
            && bytes[4..7].iter().all(u8::is_ascii_digit)
            && !bytes.get(7).is_some_and(u8::is_ascii_alphanumeric)
        {
            return (7, false);
        }
    }
    if allow_auth_scheme && let Some(scheme_len) = auth_scheme_prefix_len(val_rest) {
        let after_scheme = &val_rest[scheme_len..];
        let ws = after_scheme.len() - after_scheme.trim_start_matches([' ', '\t']).len();
        if ws > 0 {
            let cred_rest = &after_scheme[ws..];
            let cred_len = if let Some(q) = cred_rest
                .bytes()
                .next()
                .filter(|&b| b == b'"' || b == b'\'')
            {
                consume_quoted_len(cred_rest, q)
            } else {
                consume_unquoted_len(cred_rest)
            };
            if cred_len > 0 {
                return (scheme_len + ws + cred_len, false);
            }
        }
    }
    (consume_unquoted_len(val_rest), false)
}

fn auth_scheme_prefix_len(val_rest: &str) -> Option<usize> {
    let first_word_len = consume_unquoted_len(val_rest);
    if first_word_len == 0 {
        return None;
    }
    let word = &val_rest[..first_word_len];
    if matches!(
        word.to_ascii_lowercase().as_str(),
        "bearer" | "basic" | "token" | "digest" | "hmac" | "apikey"
    ) {
        Some(first_word_len)
    } else {
        None
    }
}

fn consume_quoted_len(input: &str, quote: u8) -> usize {
    let bytes = input.as_bytes();
    let mut i = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn consume_unquoted_len(input: &str) -> usize {
    input
        .find(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | ')' | '&' | '}' | ']' | '"' | '\'')
        })
        .unwrap_or(input.len())
}

fn scrub_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = "bearer ";
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(needle) {
        let start = pos + rel;
        let left_ok = start == 0
            || !input[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        let after_kw = start + needle.len();
        if !left_ok {
            out.push_str(&input[pos..after_kw]);
            pos = after_kw;
            continue;
        }
        out.push_str(&input[pos..after_kw]);
        let rest = &input[after_kw..];
        let ws = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        out.push_str(&rest[..ws]);
        let val_rest = &rest[ws..];
        let (consumed, _) = consume_field_value(val_rest, false, false);
        out.push_str("[REDACTED_TOKEN]");
        pos = after_kw + ws + consumed;
    }
    out.push_str(&input[pos..]);
    out
}

fn scrub_user_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let left_ok = i == 0
            || !input[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());

        if left_ok && let Some(prefix) = match_unix_user_prefix(&input[i..]) {
            let after = &input[i + prefix.len()..];
            if let Some(len) = redacted_user_len(after) {
                out.push_str(prefix);
                out.push_str("[REDACTED_USER]");
                i += prefix.len() + len;
                continue;
            }
            if let Some(user_len) = path_user_segment_len(after) {
                out.push_str(prefix);
                out.push_str("[REDACTED_USER]");
                i += prefix.len() + user_len;
                continue;
            }
        }

        if left_ok
            && bytes[i].is_ascii_alphabetic()
            && let Some(win_prefix_len) = match_windows_users_prefix(&input[i + 1..])
        {
            let full_prefix_len = 1 + win_prefix_len;
            let after = &input[i + full_prefix_len..];
            if let Some(len) = redacted_user_len(after) {
                out.push_str(&input[i..i + full_prefix_len]);
                out.push_str("[REDACTED_USER]");
                i += full_prefix_len + len;
                continue;
            }
            if let Some(user_len) = path_user_segment_len(after) {
                out.push_str(&input[i..i + full_prefix_len]);
                out.push_str("[REDACTED_USER]");
                i += full_prefix_len + user_len;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn match_unix_user_prefix(s: &str) -> Option<&'static str> {
    if s.starts_with("/home/") {
        Some("/home/")
    } else if s.starts_with("/Users/") {
        Some("/Users/")
    } else {
        None
    }
}

fn match_windows_users_prefix(after_drive: &str) -> Option<usize> {
    let lower = after_drive.to_ascii_lowercase();
    for sep in [":\\\\users\\\\", ":\\users\\", ":/users/"] {
        if lower.starts_with(sep) {
            return Some(sep.len());
        }
    }
    None
}

fn redacted_user_len(after: &str) -> Option<usize> {
    after
        .starts_with("[REDACTED_USER]")
        .then_some("[REDACTED_USER]".len())
}

fn path_user_segment_len(after: &str) -> Option<usize> {
    let len = after
        .find(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '/' | '\\' | '"' | '\'' | ',' | ';' | ')' | ']' | '}' | '&' | '?' | ':'
                )
        })
        .unwrap_or(after.len());
    let seg = &after[..len];
    if seg.is_empty() || seg == "." || seg == ".." {
        None
    } else {
        Some(len)
    }
}

fn scrub_emails(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut copied_until = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'@'
            && let Some((local_start, domain_end)) = match_email_bounds(bytes, i, copied_until)
        {
            out.push_str(&input[copied_until..local_start]);
            out.push_str("[REDACTED_EMAIL]");
            copied_until = domain_end;
            i = domain_end;
            continue;
        }
        i += 1;
    }
    out.push_str(&input[copied_until..]);
    out
}

fn match_email_bounds(bytes: &[u8], at_idx: usize, min_start: usize) -> Option<(usize, usize)> {
    let mut local_start = at_idx;
    while local_start > min_start {
        let b = bytes[local_start - 1];
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-') {
            local_start -= 1;
        } else {
            break;
        }
    }
    let local = &bytes[local_start..at_idx];
    if local.is_empty()
        || local.first().copied() == Some(b'.')
        || local.last().copied() == Some(b'.')
        || !local.iter().any(u8::is_ascii_alphanumeric)
    {
        return None;
    }

    let domain_start = at_idx + 1;
    let mut idx = domain_start;
    let mut label_count = 0usize;
    let mut last_label_start = domain_start;
    let mut last_label_end = domain_start;

    while idx < bytes.len() {
        let lbl_start = idx;
        while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'-') {
            idx += 1;
        }
        let lbl = &bytes[lbl_start..idx];
        if lbl.is_empty() || lbl.first().copied() == Some(b'-') || lbl.last().copied() == Some(b'-')
        {
            break;
        }
        label_count += 1;
        last_label_start = lbl_start;
        last_label_end = idx;
        if idx < bytes.len()
            && bytes[idx] == b'.'
            && idx + 1 < bytes.len()
            && (bytes[idx + 1].is_ascii_alphanumeric() || bytes[idx + 1] == b'-')
        {
            idx += 1;
        } else {
            break;
        }
    }

    if label_count < 2 {
        return None;
    }
    let tld = &bytes[last_label_start..last_label_end];
    if tld.len() < 2 || !tld.iter().all(u8::is_ascii_alphabetic) {
        return None;
    }
    if last_label_end < bytes.len()
        && (bytes[last_label_end].is_ascii_alphanumeric()
            || matches!(bytes[last_label_end], b'@' | b'_' | b'-'))
    {
        return None;
    }
    Some((local_start, last_label_end))
}

fn scrub_mac_addresses(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 17 <= bytes.len() && is_mac_at(bytes, i) {
            out.push_str("[REDACTED_MAC]");
            i += 17;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_mac_at(bytes: &[u8], start: usize) -> bool {
    let sep = bytes[start + 2];
    if sep != b':' && sep != b'-' {
        return false;
    }
    if start > 0 {
        let prev = bytes[start - 1];
        if prev.is_ascii_hexdigit() || prev == sep {
            return false;
        }
    }
    if start + 17 < bytes.len() {
        let next = bytes[start + 17];
        if next.is_ascii_hexdigit() || next == sep {
            return false;
        }
    }
    for group in 0..6 {
        let idx = start + group * 3;
        if !bytes[idx].is_ascii_hexdigit() || !bytes[idx + 1].is_ascii_hexdigit() {
            return false;
        }
        if group < 5 && bytes[idx + 2] != sep {
            return false;
        }
    }
    true
}

fn scrub_digit_secrets(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let has_sas = lower.contains("sas") || lower.contains("pairing") || lower.contains("pair_code");
    let has_otp = lower.contains("otp")
        || lower.contains("verification")
        || lower.contains("passcode")
        || lower.contains("2fa");
    if !has_sas && !has_otp {
        return line.to_string();
    }

    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let len = i - start;
            let left_bounded = !start
                .checked_sub(1)
                .is_some_and(|p| bytes[p].is_ascii_alphabetic());
            let right_bounded = !bytes.get(i).is_some_and(u8::is_ascii_alphabetic);
            if has_sas
                && left_bounded
                && len == 3
                && bytes.get(i) == Some(&b' ')
                && bytes
                    .get(i + 1..i + 4)
                    .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
                && !bytes.get(i + 4).is_some_and(u8::is_ascii_alphanumeric)
            {
                out.push_str("[REDACTED_SAS]");
                i += 4;
            } else if left_bounded && right_bounded && has_sas && len == 6 {
                out.push_str("[REDACTED_SAS]");
            } else if left_bounded && right_bounded && has_otp && (4..=8).contains(&len) {
                out.push_str("[REDACTED_OTP]");
            } else {
                out.push_str(&line[start..i]);
            }
        } else {
            let ch = line[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}
