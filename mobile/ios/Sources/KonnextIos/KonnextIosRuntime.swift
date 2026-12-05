import Foundation

#if canImport(KonnextMobileBridge)
import KonnextMobileBridge
#endif

public enum KonnextIosRuntimeError: Error, Equatable {
    case invalidInput(String)
    case unsafePath(String)
    case ssrfBlocked(String)
    case cryptoFailure(String)
}

public struct KonnextPairQrDescriptor: Sendable, Equatable {
    public let uri: String
    public let deviceId: String
    public let fingerprintHex: String
    public let sasCode: String
    public let expiresUnixSecs: UInt64

    public init(
        uri: String,
        deviceId: String,
        fingerprintHex: String,
        sasCode: String,
        expiresUnixSecs: UInt64
    ) {
        self.uri = uri
        self.deviceId = deviceId
        self.fingerprintHex = fingerprintHex
        self.sasCode = sasCode
        self.expiresUnixSecs = expiresUnixSecs
    }
}

public final class KonnextIosRuntime {
    public let deviceId: String
    public let deviceName: String

    public init(deviceId: String, deviceName: String) throws {
        guard !deviceId.isEmpty, !deviceName.isEmpty else {
            throw KonnextIosRuntimeError.invalidInput("deviceId and deviceName must be non-empty")
        }
        self.deviceId = deviceId
        self.deviceName = deviceName
    }

    public func buildPairQr(
        fingerprintHex: String,
        host: String,
        port: UInt16,
        sasCode: String,
        expiresUnixSecs: UInt64
    ) throws -> KonnextPairQrDescriptor {
        let fp = fingerprintHex.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard fp.count == 64, fp.allSatisfy({ $0.isHexDigit }) else {
            throw KonnextIosRuntimeError.invalidInput("fingerprintHex must be 64 hex chars")
        }
        guard port > 0, !host.isEmpty, host != "0.0.0.0", host != "::" else {
            throw KonnextIosRuntimeError.ssrfBlocked("invalid pairing host or port")
        }
        guard sasCode.count == 6, sasCode.allSatisfy(\.isASCII), sasCode.allSatisfy(\.isNumber) else {
            throw KonnextIosRuntimeError.invalidInput("sasCode must be 6 ASCII digits")
        }
        let addrPart = host.contains(":") ? "[\(host)]:\(port)" : "\(host):\(port)"
        let uri = "konnext://pair?v=1&id=\(deviceId)&fp=\(fp)&addr=\(addrPart)&sas=\(sasCode)&exp=\(expiresUnixSecs)"
        return KonnextPairQrDescriptor(
            uri: uri,
            deviceId: deviceId,
            fingerprintHex: fp,
            sasCode: sasCode,
            expiresUnixSecs: expiresUnixSecs
        )
    }

    public static func verifySasConstantTime(lhs: String, rhs: String) -> Bool {
        let a = Array(lhs.utf8)
        let b = Array(rhs.utf8)
        guard a.count == 6, b.count == 6 else { return false }
        var diff: UInt8 = 0
        for i in 0..<6 {
            diff |= a[i] ^ b[i]
        }
        return diff == 0
    }
}
