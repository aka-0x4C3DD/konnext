//! Pure-`std` diagnostic redaction, pre-filled `GitHub` issue URL builder, and
//! consent-gated atomic diagnostic bundle exporter for `konnext-tv`.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const REPO_BASE_URL: &str = "https://github.com/aka-0x4C3DD/konnext";
pub const ISSUE_NEW_PREFIX: &str = "https://github.com/aka-0x4C3DD/konnext/issues/new";
pub const ISSUE_BUG_TEMPLATE_SHORT_URL: &str =
    "https://github.com/aka-0x4C3DD/konnext/issues/new?template=bug_report.yml&labels=bug";
pub const ISSUE_FEEDBACK_TEMPLATE_SHORT_URL: &str = "https://github.com/aka-0x4C3DD/konnext/issues/new?template=feature_request.yml&labels=enhancement";
pub const MAX_ISSUE_URL_BYTES: usize = 6144;
pub const REDACTED_BUNDLE_FILENAME: &str = "konnext-diagnostics-redacted.txt";

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueReportKind {
    BugReport,
    Feedback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueReportInput<'a> {
    pub kind: IssueReportKind,
    pub title: &'a str,
    pub os_platform: &'a str,
    pub konnext_version: &'a str,
    pub diagnostics: &'a str,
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
                    "issue URL length {len} outside 1..={MAX_ISSUE_URL_BYTES}"
                )
            }
            Self::InvalidPrefix => write!(f, "issue URL must target {ISSUE_NEW_PREFIX}"),
            Self::DisallowedChar => write!(f, "issue URL contains disallowed characters"),
            Self::InvalidPercentEncoding => {
                write!(f, "issue URL contains malformed %XX percent-encoding")
            }
        }
    }
}

impl std::error::Error for IssueUrlError {}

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
                write!(
                    f,
                    "explicit user consent is required before exporting diagnostics"
                )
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
    let mut out = String::with_capacity(input.len());
    let mut in_pem = false;

    for line in input.lines() {
        if in_pem {
            if find_pem_marker(line, "-----END ").is_some() {
                in_pem = false;
            }
            continue;
        }
        if let Some((begin_idx, header_end, is_key)) = find_pem_begin(line) {
            out.push_str(&redact_line(&line[..begin_idx]));
            out.push_str(if is_key {
                "[REDACTED_KEY]"
            } else {
                "[REDACTED_PEM]"
            });
            let after_hdr = &line[header_end..];
            if let Some(end_close) = find_pem_marker(after_hdr, "-----END ") {
                out.push_str(&redact_line(&after_hdr[end_close..]));
            } else {
                in_pem = true;
            }
            out.push('\n');
            continue;
        }
        out.push_str(&redact_line(line));
        out.push('\n');
    }

    if !input.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

fn find_pem_marker(line: &str, prefix: &str) -> Option<usize> {
    let start = line.find(prefix)?;
    let after = start + prefix.len();
    let end_rel = line[after..].find("-----")?;
    Some(after + end_rel + 5)
}

fn find_pem_begin(line: &str) -> Option<(usize, usize, bool)> {
    let start = line.find("-----BEGIN ")?;
    let after = start + "-----BEGIN ".len();
    let end_rel = line[after..].find("-----")?;
    if end_rel == 0 {
        return None;
    }
    let header_end = after + end_rel + 5;
    let is_key = line[start..header_end].to_ascii_uppercase().contains("KEY");
    Some((start, header_end, is_key))
}

fn redact_line(line: &str) -> String {
    let s = scrub_pair_uris(line);
    let s = scrub_keyed_secrets(&s);
    let s = scrub_user_paths(&s);
    let s = scrub_mac_addresses(&s);
    let s = scrub_emails(&s);
    scrub_digit_secrets(&s)
}

fn is_value_delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ';' | ')' | '&' | '}' | ']' | '"' | '\'')
}

fn redacted_tag_len(s: &str) -> Option<usize> {
    let rest = s.strip_prefix("[REDACTED_")?;
    let close = rest.find(']')?;
    let inner = &rest[..close];
    if !inner.is_empty()
        && inner
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
    {
        Some("[REDACTED_".len() + close + 1)
    } else {
        None
    }
}

fn scrub_pair_uris(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;

    while let Some(rel) = lower[pos..].find("konnext://pair") {
        let start = pos + rel;
        let after = start + "konnext://pair".len();
        let Some(sep) = input.as_bytes().get(after).copied() else {
            break;
        };
        if sep != b'?' && sep != b'/' {
            out.push_str(&input[pos..after]);
            pos = after;
            continue;
        }
        out.push_str(&input[pos..start]);
        let rest = &input[after + 1..];
        let consumed = if let Some(tag_len) = redacted_tag_len(rest) {
            tag_len
        } else {
            rest.find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | '>' | ']' | '}')
            })
            .unwrap_or(rest.len())
        };
        if sep == b'?' {
            out.push_str("konnext://pair?[REDACTED_PAIR_URI]");
        } else {
            out.push_str("konnext://pair/[REDACTED_PAIR_URI]");
        }
        pos = after + 1 + consumed;
    }
    out.push_str(&input[pos..]);
    out
}

const SECRET_KEYS: &[(&str, &str)] = &[
    ("clipboard_text", "[REDACTED_CONTENT]"),
    ("shared_secret", "[REDACTED_SECRET]"),
    ("authorization", "[REDACTED_TOKEN]"),
    ("message_body", "[REDACTED_CONTENT]"),
    ("phone_number", "[REDACTED_PHONE]"),
    ("session_key", "[REDACTED_TOKEN]"),
    ("private_key", "[REDACTED_KEY]"),
    ("passphrase", "[REDACTED_SECRET]"),
    ("auth_token", "[REDACTED_TOKEN]"),
    ("drop_draft", "[REDACTED_CONTENT]"),
    ("clip_draft", "[REDACTED_CONTENT]"),
    ("drop_text", "[REDACTED_CONTENT]"),
    ("caller_id", "[REDACTED_PHONE]"),
    ("password", "[REDACTED_SECRET]"),
    ("sas_code", "[REDACTED_SAS]"),
    ("sms_body", "[REDACTED_CONTENT]"),
    ("api_key", "[REDACTED_TOKEN]"),
    ("secret", "[REDACTED_SECRET]"),
    ("spake2", "[REDACTED_SECRET]"),
    ("cookie", "[REDACTED_TOKEN]"),
    ("token", "[REDACTED_TOKEN]"),
    ("psk", "[REDACTED_SECRET]"),
    ("sas", "[REDACTED_SAS]"),
    ("otp", "[REDACTED_OTP]"),
];

fn allows_underscore_prefix(key: &str) -> bool {
    matches!(
        key,
        "token" | "secret" | "password" | "passphrase" | "cookie"
    )
}

fn match_keyed_secret(
    input: &str,
    lower: &str,
    idx: usize,
) -> Option<(&'static str, usize, usize)> {
    let prev = if idx == 0 {
        None
    } else {
        input[..idx].chars().next_back()
    };

    if lower[idx..].starts_with("bearer ")
        && !prev.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        let header_end = idx + "Bearer ".len();
        let after = &input[header_end..];
        let trimmed = after.len() - after.trim_start_matches([' ', '\t']).len();
        let val_start = header_end + trimmed;
        let consumed = consume_secret_value("bearer", &input[val_start..]);
        if consumed > 0 {
            return Some(("[REDACTED_TOKEN]", val_start, val_start + consumed));
        }
        return None;
    }

    for &(key, tag) in SECRET_KEYS {
        if !lower[idx..].starts_with(key) {
            continue;
        }
        let boundary_ok = match prev {
            None => true,
            Some('_') => allows_underscore_prefix(key),
            Some(c) => !c.is_ascii_alphanumeric(),
        };
        if !boundary_ok {
            continue;
        }

        let mut cur = idx + key.len();
        if let Some(q) = prev.filter(|&c| c == '"' || c == '\'')
            && input[cur..].starts_with(q)
        {
            cur += q.len_utf8();
        }
        let spaces_before_sep = input[cur..]
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        cur += spaces_before_sep;
        let Some(sep) = input.as_bytes().get(cur).copied() else {
            continue;
        };
        if sep != b'=' && sep != b':' {
            continue;
        }
        cur += 1;
        if sep == b'=' && input.as_bytes().get(cur) == Some(&b'=') {
            continue;
        }
        let spaces_after_sep = input[cur..]
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let val_start = cur + spaces_after_sep;
        let consumed = consume_secret_value(key, &input[val_start..]);
        return Some((tag, val_start, val_start + consumed));
    }
    None
}

fn consume_quoted(rest: &str, quote: char) -> usize {
    let mut escaped = false;
    let iter = rest.char_indices().skip(1);
    for (idx, ch) in iter {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return idx + ch.len_utf8();
        }
    }
    rest.len()
}

fn consume_secret_value(key: &str, after_ws: &str) -> usize {
    if let Some(tag_len) = redacted_tag_len(after_ws) {
        return tag_len;
    }
    if after_ws.starts_with('"') {
        return consume_quoted(after_ws, '"');
    }
    if after_ws.starts_with('\'') {
        return consume_quoted(after_ws, '\'');
    }
    if key == "authorization" {
        let lower = after_ws.to_ascii_lowercase();
        for scheme in ["bearer ", "basic ", "token ", "digest "] {
            if lower.starts_with(scheme) {
                let mut pos = scheme.len();
                pos += after_ws[pos..]
                    .bytes()
                    .take_while(|&b| b == b' ' || b == b'\t')
                    .count();
                let tok_len = after_ws[pos..]
                    .find(is_value_delimiter)
                    .unwrap_or(after_ws.len() - pos);
                return pos + tok_len;
            }
        }
    }
    if matches!(key, "sas" | "sas_code") {
        let bytes = after_ws.as_bytes();
        if bytes.len() >= 7
            && bytes[0..3].iter().all(u8::is_ascii_digit)
            && bytes[3] == b' '
            && bytes[4..7].iter().all(u8::is_ascii_digit)
            && (bytes.len() == 7 || is_value_delimiter(after_ws[7..].chars().next().unwrap_or(' ')))
        {
            return 7;
        }
    }
    after_ws.find(is_value_delimiter).unwrap_or(after_ws.len())
}

fn scrub_keyed_secrets(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;

    while pos < input.len() {
        if let Some((tag, val_start, val_end)) = match_keyed_secret(input, &lower, pos) {
            out.push_str(&input[pos..val_start]);
            out.push_str(tag);
            pos = val_end;
            continue;
        }
        let ch = input[pos..].chars().next().unwrap_or(' ');
        out.push(ch);
        pos += ch.len_utf8();
    }
    out
}

fn match_user_path_prefix(input: &str, idx: usize) -> Option<&str> {
    let rest = &input[idx..];
    if rest.starts_with("/home/") {
        return Some(&input[idx..idx + "/home/".len()]);
    }
    if rest.starts_with("/Users/") {
        return Some(&input[idx..idx + "/Users/".len()]);
    }
    let bytes = rest.as_bytes();
    let prev_ok = idx == 0 || !input.as_bytes()[idx - 1].is_ascii_alphanumeric();
    if prev_ok && bytes.len() >= 9 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let lower_rest = rest.to_ascii_lowercase();
        for pat in [r":\\users\\", r":\users\", ":/users/"] {
            if lower_rest[1..].starts_with(pat) {
                return Some(&input[idx..idx + 1 + pat.len()]);
            }
        }
    }
    None
}

fn scrub_user_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;

    while pos < input.len() {
        if let Some(prefix) = match_user_path_prefix(input, pos) {
            let user_start = pos + prefix.len();
            let user_rest = &input[user_start..];
            let seg_len = if let Some(tag_len) = redacted_tag_len(user_rest) {
                tag_len
            } else {
                user_rest
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(
                                c,
                                '/' | '\\' | '"' | '\'' | ',' | ';' | ')' | ']' | '}' | '&' | ':'
                            )
                    })
                    .unwrap_or(user_rest.len())
            };
            if seg_len > 0 {
                out.push_str(prefix);
                out.push_str("[REDACTED_USER]");
                pos = user_start + seg_len;
                continue;
            }
        }
        let ch = input[pos..].chars().next().unwrap_or(' ');
        out.push(ch);
        pos += ch.len_utf8();
    }
    out
}

fn is_mac_at(bytes: &[u8], idx: usize) -> bool {
    if idx + 17 > bytes.len() {
        return false;
    }
    if idx > 0
        && (bytes[idx - 1].is_ascii_hexdigit() || bytes[idx - 1] == b':' || bytes[idx - 1] == b'-')
    {
        return false;
    }
    if idx + 17 < bytes.len()
        && (bytes[idx + 17].is_ascii_hexdigit()
            || bytes[idx + 17] == b':'
            || bytes[idx + 17] == b'-')
    {
        return false;
    }
    let sep = bytes[idx + 2];
    if sep != b':' && sep != b'-' {
        return false;
    }
    for group in 0..6 {
        let off = idx + group * 3;
        if !bytes[off].is_ascii_hexdigit() || !bytes[off + 1].is_ascii_hexdigit() {
            return false;
        }
        if group < 5 && bytes[off + 2] != sep {
            return false;
        }
    }
    true
}

fn scrub_mac_addresses(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;

    while pos < input.len() {
        if is_mac_at(bytes, pos) {
            out.push_str("[REDACTED_MAC]");
            pos += 17;
            continue;
        }
        let ch = input[pos..].chars().next().unwrap_or(' ');
        out.push(ch);
        pos += ch.len_utf8();
    }
    out
}

fn is_email_local_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_email_domain_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

fn valid_email_domain(dom: &str) -> bool {
    if !dom.contains('.') || dom.starts_with('.') || dom.ends_with('.') || dom.contains("..") {
        return false;
    }
    let Some(tld) = dom.rsplit('.').next() else {
        return false;
    };
    tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
}

fn scrub_emails(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'@' {
            let mut local_start = i;
            while local_start > 0 && is_email_local_byte(bytes[local_start - 1]) {
                local_start -= 1;
            }
            let mut dom_end = i + 1;
            while dom_end < bytes.len() && is_email_domain_byte(bytes[dom_end]) {
                dom_end += 1;
            }
            let at_boundary_ok = (local_start == 0 || bytes[local_start - 1] != b'@')
                && (dom_end == bytes.len() || bytes[dom_end] != b'@');
            if local_start < i
                && dom_end > i + 1
                && at_boundary_ok
                && valid_email_domain(&input[i + 1..dom_end])
            {
                let consumed_in_out = i - local_start;
                let new_len = out.len().saturating_sub(consumed_in_out);
                out.truncate(new_len);
                out.push_str("[REDACTED_EMAIL]");
                i = dom_end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scrub_digit_secrets(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let has_sas = lower.contains("sas") || lower.contains("pairing");
    let has_otp = lower.contains("otp")
        || lower.contains("verification")
        || lower.contains("passcode")
        || lower.contains("2fa");
    if !has_sas && !has_otp {
        return line.to_string();
    }

    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let len = i - start;
            let left_alpha = start > 0 && bytes[start - 1].is_ascii_alphabetic();
            let right_alpha = i < bytes.len() && bytes[i].is_ascii_alphabetic();
            if has_sas
                && !left_alpha
                && len == 3
                && i + 4 <= bytes.len()
                && bytes[i] == b' '
                && bytes[i + 1..i + 4].iter().all(u8::is_ascii_digit)
                && (i + 4 == bytes.len() || !bytes[i + 4].is_ascii_alphanumeric())
            {
                out.push_str("[REDACTED_SAS]");
                i += 4;
            } else if has_sas && !left_alpha && !right_alpha && len == 6 {
                out.push_str("[REDACTED_SAS]");
            } else if has_otp && !left_alpha && !right_alpha && (4..=8).contains(&len) {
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

fn is_rfc3986_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
}

fn push_percent_encoded_char(out: &mut String, ch: char) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut buf = [0u8; 4];
    let encoded = ch.encode_utf8(&mut buf);
    for &b in encoded.as_bytes() {
        if is_rfc3986_unreserved(b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0F)]));
        }
    }
}

fn percent_encode_rfc3986(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        push_percent_encoded_char(&mut out, ch);
    }
    out
}

fn percent_encode_rfc3986_bounded(raw: &str, max_encoded_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_encoded_bytes));
    let mut buf = [0u8; 4];
    for ch in raw.chars() {
        let encoded = ch.encode_utf8(&mut buf);
        let needed: usize = encoded
            .as_bytes()
            .iter()
            .map(|&b| if is_rfc3986_unreserved(b) { 1 } else { 3 })
            .sum();
        if out.len() + needed > max_encoded_bytes {
            break;
        }
        push_percent_encoded_char(&mut out, ch);
    }
    out
}

fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> &str {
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
    if url.is_empty() || url.len() > MAX_ISSUE_URL_BYTES {
        return Err(IssueUrlError::LengthOutOfBounds(url.len()));
    }
    let suffix = url
        .strip_prefix(ISSUE_NEW_PREFIX)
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

/// Build an RFC 3986 percent-encoded, secret-redacted `GitHub` `issues/new` URL
/// for `konnext-tv` bounded strictly to `<= 6144` bytes (no API token or
/// automated log upload).
pub fn build_tv_issue_url(input: &IssueReportInput<'_>) -> Result<String, IssueUrlError> {
    let clean_title = redact_tv_diagnostics(truncate_utf8_bytes(input.title.trim(), 160));
    let clean_os = redact_tv_diagnostics(truncate_utf8_bytes(input.os_platform.trim(), 48));
    let clean_ver = redact_tv_diagnostics(truncate_utf8_bytes(input.konnext_version.trim(), 48));
    let clean_diag = redact_tv_diagnostics(input.diagnostics.trim());

    let encoded_title = percent_encode_rfc3986(&clean_title);
    let mut url = String::with_capacity(1024);
    match input.kind {
        IssueReportKind::BugReport => {
            url.push_str(ISSUE_NEW_PREFIX);
            url.push_str("?template=bug_report.yml&labels=bug&title=");
            url.push_str(&encoded_title);
            url.push_str("&summary=");
            url.push_str(&encoded_title);
            url.push_str("&os_platform=");
            url.push_str(&percent_encode_rfc3986(&clean_os));
            url.push_str("&konnext_version=");
            url.push_str(&percent_encode_rfc3986(&clean_ver));
            url.push_str("&diagnostics=");
        }
        IssueReportKind::Feedback => {
            url.push_str(ISSUE_NEW_PREFIX);
            url.push_str("?template=feature_request.yml&labels=enhancement&title=");
            url.push_str(&encoded_title);
            url.push_str("&summary=");
            url.push_str(&encoded_title);
            url.push_str("&diagnostics=");
        }
    }

    let note = if clean_diag.is_empty() {
        format!("Attach {REDACTED_BUNDLE_FILENAME} manually if exported.")
    } else {
        format!("{clean_diag}\n\nNote: attach {REDACTED_BUNDLE_FILENAME} manually if exported.")
    };
    let budget = MAX_ISSUE_URL_BYTES.saturating_sub(url.len());
    url.push_str(&percent_encode_rfc3986_bounded(&note, budget));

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
    if let Ok(meta) = fs::symlink_metadata(dest_dir)
        && meta.file_type().is_symlink()
    {
        return Err(DiagnosticExportError::UnsafePath(
            "destination directory cannot be a symlink".to_string(),
        ));
    }

    ensure_private_dir(dest_dir)?;

    let post_meta = fs::symlink_metadata(dest_dir)?;
    if post_meta.file_type().is_symlink() || !post_meta.is_dir() {
        return Err(DiagnosticExportError::UnsafePath(
            "destination must be a non-symlink directory".to_string(),
        ));
    }

    let final_path = dest_dir.join(REDACTED_BUNDLE_FILENAME);
    if let Ok(meta) = fs::symlink_metadata(&final_path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(DiagnosticExportError::UnsafePath(
            "target bundle path is a symlink or non-regular file".to_string(),
        ));
    }

    let redacted_body = redact_tv_diagnostics(raw_report);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dest_dir.join(format!(
        ".{REDACTED_BUNDLE_FILENAME}.{}.{seq}.tmp",
        std::process::id()
    ));

    if let Err(err) = write_private_temp_file(&tmp_path, redacted_body.as_bytes()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    if let Err(err) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    Ok(final_path)
}

fn ensure_private_dir(dir: &Path) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        if !dir.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
    }
    #[cfg(not(unix))]
    {
        if !dir.exists() {
            fs::create_dir_all(dir)?;
        }
    }
    Ok(())
}

fn write_private_temp_file(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}
