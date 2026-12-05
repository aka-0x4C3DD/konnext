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
        edition = "tv",
        applicationId = "org.konnext.Konnext.tv",
        telephonySupported = false,
        apkInstallSupported = false,
        accessibilitySupported = false,
        leanbackTv = true,
    )
}
