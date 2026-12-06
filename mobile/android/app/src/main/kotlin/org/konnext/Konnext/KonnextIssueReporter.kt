package org.konnext.Konnext

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri

object KonnextIssueReporter {
    const val ISSUE_NEW_PREFIX: String = "https://github.com/aka-0x4C3DD/konnext/issues/new"
    const val MAX_ISSUE_URL_BYTES: Int = 6144

    @JvmStatic
    external fun nativeValidateIssueUrl(url: String): String

    @JvmStatic
    external fun nativeRedactDiagnostics(raw: String): String

    @JvmStatic
    external fun nativeBuildIssueUrl(
        kind: String,
        title: String,
        osPlatform: String,
        konnextVersion: String,
        diagnostics: String,
    ): String

    fun redactDiagnostics(raw: String): String =
        if (KonnextBridge.ensureLoaded()) {
            nativeRedactDiagnostics(raw)
        } else {
            redactDiagnosticsFallback(raw)
        }

    fun validateIssueUrl(url: String): String? =
        if (KonnextBridge.ensureLoaded()) {
            try {
                nativeValidateIssueUrl(url)
            } catch (_: RuntimeException) {
                null
            }
        } else {
            validateIssueUrlFallback(url)
        }

    fun buildValidatedIssueUrl(
        kind: String,
        title: String,
        osPlatform: String = if (BuildConfig.IS_TV) "Android TV" else "Android",
        konnextVersion: String = BuildConfig.VERSION_NAME,
        diagnostics: String = "",
        includeLogsWithConsent: Boolean = false,
    ): String? {
        val effectiveDiagnostics = if (includeLogsWithConsent) diagnostics else ""
        return if (KonnextBridge.ensureLoaded()) {
            try {
                nativeBuildIssueUrl(kind, title, osPlatform, konnextVersion, effectiveDiagnostics)
            } catch (_: RuntimeException) {
                null
            }
        } else {
            buildIssueUrlFallback(kind, title, osPlatform, konnextVersion, effectiveDiagnostics)
        }
    }

    fun createIssueIntent(url: String): Intent? {
        val validated = validateIssueUrl(url) ?: return null
        return Intent(Intent.ACTION_VIEW, Uri.parse(validated)).apply {
            addCategory(Intent.CATEGORY_BROWSABLE)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
    }

    fun openIssueInBrowser(context: Context, url: String): Boolean {
        val intent = createIssueIntent(url) ?: return false
        return try {
            context.startActivity(intent)
            true
        } catch (_: ActivityNotFoundException) {
            false
        }
    }

    internal fun validateIssueUrlFallback(url: String): String? {
        val utf8Bytes = url.toByteArray(Charsets.UTF_8)
        if (utf8Bytes.isEmpty() || utf8Bytes.size > MAX_ISSUE_URL_BYTES) return null
        if (!url.startsWith(ISSUE_NEW_PREFIX)) return null
        val suffix = url.substring(ISSUE_NEW_PREFIX.length)
        if (suffix.isNotEmpty() && !suffix.startsWith('?')) return null

        var i = 0
        while (i < url.length) {
            val ch = url[i]
            val allowed = ch in 'A'..'Z' ||
                ch in 'a'..'z' ||
                ch in '0'..'9' ||
                ch in "-._~:/?=&+#%"
            if (!allowed) return null
            if (ch == '%') {
                if (i + 2 >= url.length || !isHexDigit(url[i + 1]) || !isHexDigit(url[i + 2])) {
                    return null
                }
                i += 3
            } else {
                i += 1
            }
        }
        return url
    }

    internal fun redactDiagnosticsFallback(raw: String): String {
        val out = StringBuilder(raw.length)
        var inPem = false
        val lines = raw.split('\n')
        for ((idx, rawLine) in lines.withIndex()) {
            val line = rawLine.trimEnd('\r')
            if (inPem) {
                if (line.contains("-----END ") && line.contains("-----")) {
                    inPem = false
                }
                continue
            }
            val beginIdx = line.indexOf("-----BEGIN ")
            if (beginIdx >= 0) {
                val endHdr = line.indexOf("-----", beginIdx + 11)
                if (endHdr > beginIdx + 11) {
                    val hdr = line.substring(beginIdx, endHdr + 5)
                    val tag = if (hdr.uppercase().contains("KEY")) "[REDACTED_KEY]" else "[REDACTED_PEM]"
                    out.append(redactLineFallback(line.substring(0, beginIdx))).append(tag)
                    val closeMarker = line.indexOf("-----END ", endHdr + 5)
                    if (closeMarker >= 0) {
                        val closeEnd = line.indexOf("-----", closeMarker + 9)
                        if (closeEnd >= 0) {
                            out.append(redactLineFallback(line.substring(closeEnd + 5)))
                        }
                    } else {
                        inPem = true
                    }
                    if (idx + 1 < lines.size) out.append('\n')
                    continue
                }
            }
            out.append(redactLineFallback(line))
            if (idx + 1 < lines.size) out.append('\n')
        }
        return out.toString()
    }

    private fun redactLineFallback(line: String): String {
        var s = line.replace(Regex("(?i)konnext://pair\\?[^\\s\"',;)>\\]}]+"), "konnext://pair?[REDACTED_PAIR_URI]")
        s = s.replace(
            Regex("(?i)(?:^|(?<=[^A-Za-z0-9_]))((?:\"|')?(?:auth_token|token|api_key|session_key|cookie|authorization|password|secret|shared_secret|passphrase|private_key|psk|spake2|sas_code|sas|otp|clipboard_text|drop_text|clip_draft|drop_draft|sms_body|message_body|phone_number|caller_id)(?:\"|')?\\s*[=:]\\s*)(?:\\[REDACTED(?:_[A-Z]+)?\\]|\"[^\"]*\"|'[^']*'|[^\\s,;\\)&\\}\\]]+)"),
            "$1[REDACTED]",
        )
        s = s.replace(Regex("(?i)\\bbearer\\s+[^\\s,;\\)&\\}]+"), "Bearer [REDACTED_TOKEN]")
        s = s.replace(Regex("(/home/|/Users/|[A-Za-z]:\\\\\\\\Users\\\\\\\\|[A-Za-z]:\\\\Users\\\\|[A-Za-z]:/Users/)[^\\s/\\\\\"',;\\)\\]&:]+"), "$1[REDACTED_USER]")
        s = s.replace(Regex("\\b([0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}\\b"), "[REDACTED_MAC]")
        s = s.replace(Regex("[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\\.[A-Za-z]{2,}"), "[REDACTED_EMAIL]")
        return s
    }

    private fun buildIssueUrlFallback(
        kind: String,
        title: String,
        osPlatform: String,
        konnextVersion: String,
        diagnostics: String,
    ): String? {
        val normKind = kind.trim().lowercase()
        val isFeedback = when (normKind) {
            "bug", "bug_report" -> false
            "feedback", "feature", "feature_request", "enhancement" -> true
            else -> return null
        }
        val cleanTitle = redactDiagnosticsFallback(title.trim()).take(160)
        val cleanOs = redactDiagnosticsFallback(osPlatform.trim()).take(48)
        val cleanVer = redactDiagnosticsFallback(konnextVersion.trim()).take(48)
        val cleanDiag = redactDiagnosticsFallback(diagnostics.trim())

        val encodedTitle = percentEncodeRfc3986(cleanTitle)
        val prefix = StringBuilder(512)
        prefix.append(ISSUE_NEW_PREFIX)
        if (isFeedback) {
            prefix.append("?template=feature_request.yml&labels=enhancement&title=")
            prefix.append(encodedTitle)
            prefix.append("&summary=")
            prefix.append(encodedTitle)
            prefix.append("&diagnostics=")
        } else {
            prefix.append("?template=bug_report.yml&labels=bug&title=")
            prefix.append(encodedTitle)
            prefix.append("&summary=")
            prefix.append(encodedTitle)
            prefix.append("&os_platform=")
            prefix.append(percentEncodeRfc3986(cleanOs))
            prefix.append("&konnext_version=")
            prefix.append(percentEncodeRfc3986(cleanVer))
            prefix.append("&diagnostics=")
        }

        val note = if (cleanDiag.isEmpty()) {
            "Attach konnext-diagnostics-redacted.txt manually if exported."
        } else {
            "$cleanDiag\n\nNote: attach konnext-diagnostics-redacted.txt manually if exported."
        }
        val budget = (MAX_ISSUE_URL_BYTES - prefix.length).coerceAtLeast(0)
        val encodedDiag = percentEncodeRfc3986Bounded(note, budget)
        val url = prefix.append(encodedDiag).toString()
        return validateIssueUrlFallback(url)
    }

    private fun percentEncodeRfc3986(raw: String): String =
        percentEncodeRfc3986Bounded(raw, Int.MAX_VALUE)

    private fun percentEncodeRfc3986Bounded(raw: String, maxBytes: Int): String {
        val hex = "0123456789ABCDEF"
        val out = StringBuilder(raw.length.coerceAtMost(maxBytes))
        var i = 0
        while (i < raw.length) {
            val cp = raw.codePointAt(i)
            val cpStr = String(Character.toChars(cp))
            val utf8 = cpStr.toByteArray(Charsets.UTF_8)
            var needed = 0
            for (b in utf8) {
                needed += if (isUnreserved(b)) 1 else 3
            }
            if (out.length + needed > maxBytes) break
            for (b in utf8) {
                val u = b.toInt() and 0xFF
                if (isUnreserved(b)) {
                    out.append(u.toChar())
                } else {
                    out.append('%')
                    out.append(hex[u ushr 4])
                    out.append(hex[u and 0x0F])
                }
            }
            i += Character.charCount(cp)
        }
        return out.toString()
    }

    private fun isUnreserved(b: Byte): Boolean {
        val c = b.toInt() and 0xFF
        return c in 'A'.code..'Z'.code ||
            c in 'a'.code..'z'.code ||
            c in '0'.code..'9'.code ||
            c == '-'.code ||
            c == '_'.code ||
            c == '.'.code ||
            c == '~'.code
    }

    private fun isHexDigit(ch: Char): Boolean =
        ch in '0'..'9' || ch in 'a'..'f' || ch in 'A'..'F'
}
