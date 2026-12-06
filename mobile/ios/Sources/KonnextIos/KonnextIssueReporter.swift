import Foundation
import KonnextMobileBridge

#if canImport(UIKit)
import UIKit
#elseif canImport(AppKit)
import AppKit
#endif

#if canImport(SwiftUI)
import SwiftUI
#endif

public enum KonnextIssueReporter {
    public static func redactDiagnostics(_ raw: String) -> String {
        redactDiagnosticText(raw: raw)
    }

    public static func validateIssueUrl(_ rawUrl: String) throws -> URL {
        let validated: String
        do {
            validated = try validateGithubIssueUrl(url: rawUrl)
        } catch let err as IosBridgeError {
            throw KonnextIosRuntimeError.fromBridge(err)
        }
        guard let url = URL(string: validated) else {
            throw KonnextIosRuntimeError.invalidInput("invalid GitHub issue URL")
        }
        return url
    }

    public static func buildValidatedIssueUrl(
        kind: String,
        title: String,
        osPlatform: String = "iOS",
        konnextVersion: String = "0.1.0",
        diagnostics: String = "",
        includeLogsWithConsent: Bool = false
    ) throws -> URL {
        let effectiveDiagnostics = includeLogsWithConsent ? diagnostics : ""
        let built: String
        do {
            built = try buildGithubIssueUrl(
                kind: kind,
                title: title,
                osPlatform: osPlatform,
                konnextVersion: konnextVersion,
                diagnostics: effectiveDiagnostics
            )
        } catch let err as IosBridgeError {
            throw KonnextIosRuntimeError.fromBridge(err)
        }
        guard let url = URL(string: built) else {
            throw KonnextIosRuntimeError.invalidInput("generated GitHub issue URL is malformed")
        }
        return url
    }

    @discardableResult
    public static func openIssueUrl(
        _ rawUrl: String,
        completion: (@Sendable (Bool) -> Void)? = nil
    ) -> URL? {
        guard let url = try? validateIssueUrl(rawUrl) else {
            completion?(false)
            return nil
        }
        Task { @MainActor in
            #if canImport(UIKit) && !os(watchOS)
            UIApplication.shared.open(url, options: [:]) { ok in
                completion?(ok)
            }
            #elseif canImport(AppKit)
            let ok = NSWorkspace.shared.open(url)
            completion?(ok)
            #else
            completion?(false)
            #endif
        }
        return url
    }
}

#if canImport(SwiftUI)
@available(iOS 16.0, macOS 13.0, *)
public struct KonnextIssueReportLink: View {
    private let label: String
    private let destination: URL?

    public init(label: String, rawUrl: String) {
        self.label = label
        self.destination = try? KonnextIssueReporter.validateIssueUrl(rawUrl)
    }

    @ViewBuilder
    public var body: some View {
        if let destination {
            Link(label, destination: destination)
        }
    }
}
#endif
