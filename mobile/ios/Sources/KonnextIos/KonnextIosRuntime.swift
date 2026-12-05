import Foundation
import KonnextMobileBridge

public enum KonnextIosRuntimeError: Error, Equatable {
    case invalidInput(String)
    case unsafePath(String)
    case ssrfBlocked(String)
    case cryptoFailure(String)
    case ioFailure(String)

    static func fromBridge(_ err: IosBridgeError) -> KonnextIosRuntimeError {
        switch err {
        case .InvalidInput(let message):
            return .invalidInput(message)
        case .UnsafePath(let message):
            return .unsafePath(message)
        case .SsrfBlocked(let message):
            return .ssrfBlocked(message)
        case .Crypto(let message):
            return .cryptoFailure(message)
        case .Io(let message):
            return .ioFailure(message)
        }
    }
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
    public let nativeBridge: KonnextIosBridge

    public init(deviceId: String, deviceName: String) throws {
        guard !deviceId.isEmpty, !deviceName.isEmpty else {
            throw KonnextIosRuntimeError.invalidInput("deviceId and deviceName must be non-empty")
        }
        do {
            self.nativeBridge = try KonnextIosBridge(
                config: .defaultIos(deviceId: deviceId, deviceName: deviceName)
            )
        } catch let err as IosBridgeError {
            throw KonnextIosRuntimeError.fromBridge(err)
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
        do {
            let bundle = try nativeBridge.buildPairQr(
                fingerprintHex: fingerprintHex,
                host: host,
                port: port,
                sasCode: sasCode,
                expiresUnixSecs: expiresUnixSecs
            )
            return KonnextPairQrDescriptor(
                uri: bundle.uri,
                deviceId: bundle.deviceId,
                fingerprintHex: bundle.fingerprintHex,
                sasCode: bundle.sasCode,
                expiresUnixSecs: bundle.expiresUnixSecs
            )
        } catch let err as IosBridgeError {
            throw KonnextIosRuntimeError.fromBridge(err)
        }
    }

    public func verifySas(lhs: String, rhs: String) -> Bool {
        (try? nativeBridge.verifySasToken(sasCode: lhs, expectedSasCode: rhs)) ?? false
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
