import Foundation
import Vision
import ImageIO
import os

#if canImport(UIKit)
import UIKit
#endif

public enum VisionOCRError: Error, LocalizedError, Equatable, Sendable {
    case invalidImageData
    case noTextDetected
    case recognitionFailed

    public var errorDescription: String? {
        switch self {
        case .invalidImageData:
            return "Could not decode the selected image."
        case .noTextDetected:
            return "No readable text was found in this image."
        case .recognitionFailed:
            return "On-device text recognition failed."
        }
    }
}

/// 100% on-device Apple Vision OCR actor.
/// Executes off the main actor, normalizes EXIF orientation, and caps decoded image size
/// to avoid memory spikes on high-resolution photos.
public actor LocalVisionOCR {
    private static let maxPixelDimension: CGFloat = 2048
    private static let logger = Logger(subsystem: "ke.co.archai.companion", category: "VisionOCR")

    public init() {}

    public func recognizeText(from imageData: Data) throws -> String {
        try Task.checkCancellation()

        guard let source = CGImageSourceCreateWithData(imageData as CFData, nil) else {
            throw VisionOCRError.invalidImageData
        }

        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: Int(Self.maxPixelDimension)
        ]

        guard let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
            ?? CGImageSourceCreateImageAtIndex(source, 0, nil) else {
            throw VisionOCRError.invalidImageData
        }

        return try recognizeText(from: cgImage, orientation: .up)
    }

    public func recognizeText(
        from cgImage: CGImage,
        orientation: CGImagePropertyOrientation = .up
    ) throws -> String {
        try Task.checkCancellation()

        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = true

        let handler = VNImageRequestHandler(cgImage: cgImage, orientation: orientation, options: [:])
        do {
            try handler.perform([request])
        } catch {
            Self.logger.error("VNImageRequestHandler failed: \(error.localizedDescription, privacy: .private)")
            throw VisionOCRError.recognitionFailed
        }

        try Task.checkCancellation()

        let lines = (request.results ?? [])
            .compactMap { $0.topCandidates(1).first?.string }
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }

        let combined = lines.joined(separator: "\n")
        guard !combined.isEmpty else {
            throw VisionOCRError.noTextDetected
        }
        return combined
    }
}
