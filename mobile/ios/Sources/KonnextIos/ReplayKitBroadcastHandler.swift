import Foundation
import ReplayKit

public enum ReplayKitChunkValidationError: Error, Equatable {
    case invalidDimensions
    case emptyOrOversized
    case missingAnnexBNal
}

public struct ReplayKitChunkMetadata: Sendable, Equatable {
    public let width: UInt32
    public let height: UInt32
    public let byteCount: Int
    public let nalCount: UInt32
    public let isKeyframe: Bool

    public init(width: UInt32, height: UInt32, byteCount: Int, nalCount: UInt32, isKeyframe: Bool) {
        self.width = width
        self.height = height
        self.byteCount = byteCount
        self.nalCount = nalCount
        self.isKeyframe = isKeyframe
    }
}

public enum ReplayKitH264Validator {
    public static let maxChunkBytes = 8 * 1024 * 1024

    public static func validateAnnexB(width: UInt32, height: UInt32, data: Data) throws -> ReplayKitChunkMetadata {
        guard (1...4_096).contains(width), (1...4_096).contains(height) else {
            throw ReplayKitChunkValidationError.invalidDimensions
        }
        guard !data.isEmpty, data.count <= maxChunkBytes else {
            throw ReplayKitChunkValidationError.emptyOrOversized
        }
        let bytes = [UInt8](data)
        var nalCount: UInt32 = 0
        var isKeyframe = false
        var idx = 0
        while idx + 3 < bytes.count {
            let startLen: Int
            if idx + 4 <= bytes.count && bytes[idx] == 0 && bytes[idx + 1] == 0 && bytes[idx + 2] == 0 && bytes[idx + 3] == 1 {
                startLen = 4
            } else if bytes[idx] == 0 && bytes[idx + 1] == 0 && bytes[idx + 2] == 1 {
                startLen = 3
            } else {
                idx += 1
                continue
            }
            if idx + startLen < bytes.count {
                nalCount += 1
                let nalType = bytes[idx + startLen] & 0x1F
                if nalType == 5 || nalType == 7 {
                    isKeyframe = true
                }
            }
            idx += startLen + 1
        }
        guard nalCount > 0 else {
            throw ReplayKitChunkValidationError.missingAnnexBNal
        }
        return ReplayKitChunkMetadata(
            width: width,
            height: height,
            byteCount: data.count,
            nalCount: nalCount,
            isKeyframe: isKeyframe
        )
    }
}

#if os(iOS)
import CoreMedia

open class ReplayKitBroadcastHandler: RPBroadcastSampleHandler {
    public var onValidatedFrame: ((Data, ReplayKitChunkMetadata) -> Void)?

    override open func broadcastStarted(withSetupInfo setupInfo: [String: NSObject]?) {
        // Ready to stream ReplayKit H.264 frames into KonnextIosBridge.
    }

    override open func processSampleBuffer(_ sampleBuffer: CMSampleBuffer, with sampleBufferType: RPSampleBufferType) {
        guard sampleBufferType == .video else { return }
        guard let blockBuffer = CMSampleBufferGetDataBuffer(sampleBuffer) else { return }
        var totalLength = 0
        var pointer: UnsafeMutablePointer<Int8>?
        let status = CMBlockBufferGetDataPointer(
            blockBuffer,
            atOffset: 0,
            lengthAtOffsetOut: nil,
            totalLengthOut: &totalLength,
            dataPointerOut: &pointer
        )
        guard status == noErr, let rawPtr = pointer, totalLength > 0 else { return }
        let payload = Data(bytes: rawPtr, count: totalLength)
        if let meta = try? ReplayKitH264Validator.validateAnnexB(width: 1280, height: 720, data: payload) {
            onValidatedFrame?(payload, meta)
        }
    }
}
#endif
