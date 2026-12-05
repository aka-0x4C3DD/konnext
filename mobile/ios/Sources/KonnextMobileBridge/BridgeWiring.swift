import Foundation

public enum KonnextBridgeConstants {
    public static let appId = "org.konnext.Konnext"
    public static let protocolVersion: UInt16 = 1
    public static let bleServiceUUID = "4b4e5854-0001-4000-8000-6b6f6e6e6578"
    public static let bleControlCharUUID = "4b4e5854-0002-4000-8000-6b6f6e6e6578"
    public static let maxPhoneNetPacketBytes = 65_536
    public static let maxReplayKitChunkBytes = 8 * 1024 * 1024
}

public enum KonnextMobileFlavor: String, Sendable, Equatable {
    case standard
    case full
    case tv
    case ios
}

public struct KonnextIosBridgeConfig: Sendable, Equatable {
    public let deviceId: String
    public let deviceName: String
    public let flavor: KonnextMobileFlavor
    public let maxPhoneNetQueue: UInt32

    public init(
        deviceId: String,
        deviceName: String,
        flavor: KonnextMobileFlavor = .ios,
        maxPhoneNetQueue: UInt32 = 256
    ) {
        self.deviceId = deviceId
        self.deviceName = deviceName
        self.flavor = flavor
        self.maxPhoneNetQueue = maxPhoneNetQueue
    }
}

public struct KonnextPhoneNetStats: Sendable, Equatable {
    public let active: Bool
    public let cellularConnected: Bool
    public let activeTunnels: UInt16
    public let bytesTx: UInt64
    public let bytesRx: UInt64
    public let queuedOutbound: UInt32
    public let queuedInbound: UInt32

    public init(
        active: Bool,
        cellularConnected: Bool,
        activeTunnels: UInt16,
        bytesTx: UInt64,
        bytesRx: UInt64,
        queuedOutbound: UInt32,
        queuedInbound: UInt32
    ) {
        self.active = active
        self.cellularConnected = cellularConnected
        self.activeTunnels = activeTunnels
        self.bytesTx = bytesTx
        self.bytesRx = bytesRx
        self.queuedOutbound = queuedOutbound
        self.queuedInbound = queuedInbound
    }
}
