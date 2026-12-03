const OTP_KEYWORDS: &[&str] = &[
    "code",
    "otp",
    "passcode",
    "verification",
    "verify",
    "2fa",
    "pin",
    "auth",
    "login",
    "security",
    "token",
];

#[must_use]
pub fn extract_otp(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let end = i;
            let len = end - start;
            if (4..=8).contains(&len) && is_valid_otp_candidate(bytes, &lower, start, end) {
                return Some(text[start..end].to_string());
            }
        } else {
            i += 1;
        }
    }
    None
}

fn is_valid_otp_candidate(bytes: &[u8], lower: &str, start: usize, end: usize) -> bool {
    if start > 0 {
        let prev = bytes[start - 1];
        if matches!(prev, b'$' | b'#' | b'.' | b'/') || prev.is_ascii_alphabetic() {
            return false;
        }
        // Reject UTF-8 multi-byte currency symbols immediately before digits (€, £, ₹)
        let prefix = &lower[..start];
        if prefix.ends_with('€') || prefix.ends_with('£') || prefix.ends_with('₹') {
            return false;
        }
    }
    if end < bytes.len() && bytes[end].is_ascii_alphabetic() {
        return false;
    }

    let win_start = lower.floor_char_boundary(start.saturating_sub(48));
    let win_end = lower.ceil_char_boundary((end + 48).min(lower.len()));
    let window = &lower[win_start..win_end];
    let has_keyword = OTP_KEYWORDS.iter().any(|kw| window.contains(kw));
    if !has_keyword {
        return false;
    }

    // Reject 4-digit year-like numbers unless directly labeled with a code/pin/otp prefix.
    if end - start == 4
        && let Ok(val) = lower[start..end].parse::<u32>()
        && (1990..=2099).contains(&val)
    {
        let before_start = lower.floor_char_boundary(start.saturating_sub(14));
        let before = &lower[before_start..start];
        return before.contains("pin") || before.contains("otp") || before.contains("code");
    }

    true
}
