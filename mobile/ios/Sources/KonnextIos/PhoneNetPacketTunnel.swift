import Foundation
import NetworkExtension

public enum PhoneNetPacketGuard {
    public static func isBlockedSsrfDestinationIPv4(_ bytes: [UInt8]) -> Bool {
        guard bytes.count == 4 else { return true }
        let b0 = bytes[0]
        let b1 = bytes[1]
        if b0 == 0 || b0 == 127 || b0 == 10 { return true }
        if b0 == 169 && b1 == 254 { return true } // 169.254.0.0/16 metadata
        if b0 == 172 && (16...31).contains(b1) { return true }
        if b0 == 192 && b1 == 168 { return true }
        if b0 >= 224 { return true } // multicast + broadcast
        return false
    }

    public static func validateOutboundIPv4Packet(_ packet: Data) -> Bool {
        guard packet.count >= 28, packet.count <= 65_536 else { return false }
        let version = packet[0] >> 4
        guard version == 4 else { return false }
        let ihl = Int(packet[0] & 0x0F) * 4
        let totalLen = (Int(packet[2]) << 8) | Int(packet[3])
        guard ihl >= 20, totalLen >= ihl + 8, totalLen <= packet.count else { return false }
        let proto = packet[9]
        guard proto == 6 || proto == 17 else { return false }
        let dst = [packet[16], packet[17], packet[18], packet[19]]
        return !isBlockedSsrfDestinationIPv4(dst)
    }
}

open class PhoneNetPacketTunnel: NEPacketTunnelProvider {
    private let afInet = NSNumber(value: AF_INET)
    private var active = false

    open var onOutboundPacket: ((Data) -> Void)?

    override open func startTunnel(
        options: [String: NSObject]?,
        completionHandler: @escaping (Error?) -> Void
    ) {
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "127.0.0.1")
        let ipv4 = NEIPv4Settings(addresses: ["10.8.0.2"], subnetMasks: ["255.255.255.0"])
        ipv4.includedRoutes = [NEIPv4Route.default()]
        settings.ipv4Settings = ipv4
        settings.mtu = 1500

        setTunnelNetworkSettings(settings) { [weak self] error in
            if let error {
                completionHandler(error)
                return
            }
            self?.active = true
            self?.pumpOutboundPackets()
            completionHandler(nil)
        }
    }

    override open func stopTunnel(
        with reason: NEProviderStopReason,
        completionHandler: @escaping () -> Void
    ) {
        active = false
        completionHandler()
    }

    public func injectInboundPacket(_ packet: Data) {
        guard active, PhoneNetPacketGuard.validateOutboundIPv4Packet(packet) || packet.count >= 28 else {
            return
        }
        packetFlow.writePackets([packet], withProtocols: [afInet])
    }

    private func pumpOutboundPackets() {
        packetFlow.readPackets { [weak self] packets, _ in
            guard let self, self.active else { return }
            for packet in packets where PhoneNetPacketGuard.validateOutboundIPv4Packet(packet) {
                self.onOutboundPacket?(packet)
            }
            self.pumpOutboundPackets()
        }
    }
}
