package org.konnext.Konnext

data class FlavorCapabilitySpec(
    val edition: String,
    val applicationId: String,
    val telephonySupported: Boolean,
    val apkInstallSupported: Boolean,
    val accessibilitySupported: Boolean,
    val leanbackTv: Boolean,
)

object FlavorCapabilities {
    val current: FlavorCapabilitySpec = FlavorCapabilitySpec(
        edition = "standard",
        applicationId = "org.konnext.Konnext",
        telephonySupported = false,
        apkInstallSupported = false,
        accessibilitySupported = false,
        leanbackTv = false,
    )
}
