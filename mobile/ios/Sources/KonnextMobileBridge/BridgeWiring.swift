import Foundation

public typealias KonnextMobileFlavor = MobileFlavorKind
public typealias KonnextIosBridgeConfig = IosBridgeConfig
public typealias KonnextPhoneNetStats = PhoneNetTunnelStats

public enum KonnextBridgeConstants {
    public static var appId: String { bridgeAppId() }
    public static var protocolVersion: UInt16 { bridgeProtocolVersion() }
    public static let bleServiceUUID = "4b4e5854-0001-4000-8000-6b6f6e6e6578"
    public static let bleControlCharUUID = "4b4e5854-0002-4000-8000-6b6f6e6e6578"
    public static let maxPhoneNetPacketBytes = 65_536
    public static let maxReplayKitChunkBytes = 8 * 1024 * 1024
}

public extension IosBridgeConfig {
    static func defaultIos(
        deviceId: String,
        deviceName: String,
        maxPhoneNetQueue: UInt32 = 256
    ) -> IosBridgeConfig {
        IosBridgeConfig(
            deviceId: deviceId,
            deviceName: deviceName,
            flavor: .ios,
            maxPhonenetQueue: maxPhoneNetQueue
        )
    }
}
