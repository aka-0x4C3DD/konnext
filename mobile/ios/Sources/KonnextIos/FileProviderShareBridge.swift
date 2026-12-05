import FileProvider
import Foundation

public enum FileProviderSandboxError: Error, Equatable {
    case invalidRelativePath(String)
    case symlinkEscape(String)
}

public struct FileProviderTarget: Sendable, Equatable {
    public let destinationURL: URL
    public let tempPartURL: URL

    public init(destinationURL: URL, tempPartURL: URL) {
        self.destinationURL = destinationURL
        self.tempPartURL = tempPartURL
    }
}

public final class FileProviderShareBridge {
    public static let partSuffix = ".konnext.part"
    private let sandboxRoot: URL

    public init(sandboxRoot: URL) throws {
        try FileManager.default.createDirectory(at: sandboxRoot, withIntermediateDirectories: true)
        self.sandboxRoot = sandboxRoot.resolvingSymlinksInPath()
    }

    public func resolveSafeDestination(relativePath: String) throws -> FileProviderTarget {
        guard !relativePath.isEmpty, !relativePath.contains("\u{0}") else {
            throw FileProviderSandboxError.invalidRelativePath(relativePath)
        }
        guard !relativePath.hasPrefix("/"), !relativePath.hasPrefix("\\") else {
            throw FileProviderSandboxError.invalidRelativePath(relativePath)
        }

        let parts = relativePath
            .split(omittingEmptySubsequences: true) { $0 == "/" || $0 == "\\" }
            .map(String.init)
            .filter { $0 != "." }

        guard !parts.isEmpty, !parts.contains(".."), !parts.contains(where: { $0.contains(":") }) else {
            throw FileProviderSandboxError.invalidRelativePath(relativePath)
        }

        var cursor = sandboxRoot
        for part in parts {
            cursor = cursor.appendingPathComponent(part, isDirectory: false)
            if let attrs = try? FileManager.default.attributesOfItem(atPath: cursor.path),
               let fileType = attrs[.type] as? FileAttributeType,
               fileType == .typeSymbolicLink {
                throw FileProviderSandboxError.symlinkEscape(relativePath)
            }
        }

        let partURL = URL(fileURLWithPath: cursor.path + Self.partSuffix)
        return FileProviderTarget(destinationURL: cursor, tempPartURL: partURL)
    }

    public func atomicStageFile(data: Data, relativePath: String) throws -> URL {
        let target = try resolveSafeDestination(relativePath: relativePath)
        let parent = target.destinationURL.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: parent, withIntermediateDirectories: true)
        try data.write(to: target.tempPartURL, options: .atomic)
        if FileManager.default.fileExists(atPath: target.destinationURL.path) {
            try FileManager.default.removeItem(at: target.destinationURL)
        }
        try FileManager.default.moveItem(at: target.tempPartURL, to: target.destinationURL)
        return target.destinationURL
    }
}
