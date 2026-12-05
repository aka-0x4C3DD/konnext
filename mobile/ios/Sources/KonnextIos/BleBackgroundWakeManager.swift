import CoreBluetooth
import Foundation

public struct BleWakeEnvelope: Sendable, Equatable {
    public static let serviceUuidString = "4b4e5854-0001-4000-8000-6b6f6e6e6578"
    public static let controlCharUuidString = "4b4e5854-0002-4000-8000-6b6f6e6e6578"
    public static let magic: [UInt8] = [0x4B, 0x4E, 0x58, 0x57] // "KNXW"

    public let peerFingerprintHex: String
    public let wakeFlags: UInt8
    public let counter: UInt64
    public let payload: Data

    public init(peerFingerprintHex: String, wakeFlags: UInt8, counter: UInt64, payload: Data) {
        self.peerFingerprintHex = peerFingerprintHex
        self.wakeFlags = wakeFlags
        self.counter = counter
        self.payload = payload
    }
}

public final class BleBackgroundWakeManager: NSObject, CBCentralManagerDelegate {
    public static let restorationIdentifier = "org.konnext.Konnext.ble.wake"
    public let serviceUUID = CBUUID(string: BleWakeEnvelope.serviceUuidString)
    public let controlCharUUID = CBUUID(string: BleWakeEnvelope.controlCharUuidString)

    private var centralManager: CBCentralManager?
    public private(set) var discoveredPeripheralIds: [UUID] = []

    public override init() {
        super.init()
    }

    public func startScanning(queue: DispatchQueue? = nil) {
        let options: [String: Any] = [
            CBCentralManagerOptionRestoreIdentifierKey: Self.restorationIdentifier,
            CBCentralManagerOptionShowPowerAlertKey: false,
        ]
        let manager = CBCentralManager(delegate: self, queue: queue, options: options)
        centralManager = manager
    }

    public func stopScanning() {
        centralManager?.stopScan()
    }

    public func centralManagerDidUpdateState(_ central: CBCentralManager) {
        guard central.state == .poweredOn else { return }
        central.scanForPeripherals(
            withServices: [serviceUUID],
            options: [CBCentralManagerScanOptionAllowDuplicatesKey: false]
        )
    }

    public func centralManager(_ central: CBCentralManager, willRestoreState dict: [String: Any]) {
        if let peripherals = dict[CBCentralManagerRestoredStatePeripheralsKey] as? [CBPeripheral] {
            discoveredPeripheralIds = peripherals.map(\.identifier)
        }
    }

    public func centralManager(
        _ central: CBCentralManager,
        didDiscover peripheral: CBPeripheral,
        advertisementData: [String: Any],
        rssi RSSI: NSNumber
    ) {
        if !discoveredPeripheralIds.contains(peripheral.identifier) {
            discoveredPeripheralIds.append(peripheral.identifier)
        }
    }
}
