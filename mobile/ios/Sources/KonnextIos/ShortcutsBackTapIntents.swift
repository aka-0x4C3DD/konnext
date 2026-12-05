import AppIntents
import Foundation

public enum KonnextShortcutAction: String, CaseIterable, Sendable {
    case togglePhoneNet = "toggle_phonenet"
    case sendClipboard = "send_clipboard"
    case findDesk = "find_desk"
    case lockDesk = "lock_desk"
    case quickDrop = "quick_drop"
    case startPhotoBackup = "start_photo_backup"
}

public enum KonnextShortcutDispatcher {
    public static func validateAndFormat(action: String, argument: String?) -> String? {
        guard KonnextShortcutAction.allCases.contains(where: { $0.rawValue == action }) else {
            return nil
        }
        let cleanArg = argument?
            .filter { !$0.isNewline && $0 != "\u{0}" }
            .trimmingCharacters(in: .whitespacesAndNewlines)
        if let cleanArg, !cleanArg.isEmpty {
            return "\(action):\(cleanArg)"
        }
        return action
    }
}

@available(iOS 16.0, macOS 13.0, *)
public struct KonnextQuickActionIntent: AppIntent {
    public static var title: LocalizedStringResource = "Run Konnext Quick Action"
    public static var description = IntentDescription(
        "Triggers a Back Tap or Siri Shortcut command such as PhoneNet toggle, clipboard send, or desk find."
    )

    @Parameter(title: "Action Identifier")
    public var actionId: String

    @Parameter(title: "Optional Argument")
    public var argument: String?

    public init() {
        self.actionId = KonnextShortcutAction.togglePhoneNet.rawValue
        self.argument = nil
    }

    public init(actionId: String, argument: String? = nil) {
        self.actionId = actionId
        self.argument = argument
    }

    public func perform() async throws -> some IntentResult & ReturnsValue<String> {
        guard let formatted = KonnextShortcutDispatcher.validateAndFormat(action: actionId, argument: argument) else {
            throw NSError(
                domain: "org.konnext.Konnext.shortcuts",
                code: 1,
                userInfo: [NSLocalizedDescriptionKey: "Unsupported Konnext shortcut action '\(actionId)'"]
            )
        }
        return .result(value: "dispatched:\(formatted)")
    }
}

@available(iOS 16.0, macOS 13.0, *)
public struct KonnextAppShortcuts: AppShortcutsProvider {
    public static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: KonnextQuickActionIntent(),
            phrases: [
                "Toggle PhoneNet in \(.applicationName)",
                "Run Konnext action in \(.applicationName)",
            ],
            shortTitle: "Konnext Action",
            systemImageName: "link.circle"
        )
    }
}
