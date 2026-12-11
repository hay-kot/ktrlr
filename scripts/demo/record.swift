// Records one window with ScreenCaptureKit: only that window's pixels (nothing that
// passes over it), with the real cursor, at 60 fps, into an H.264 .mov.
//
//   swift scripts/demo/record.swift <pid> <out.mov> <seconds> [stop-file]
//
// It stops after <seconds>, or earlier when stop-file appears. It writes
// <out.mov>.json with the clock time of the first frame (epoch seconds), so
// drive.swift's event log can be matched to the clip.
import AVFoundation
import Cocoa
import ScreenCaptureKit

let args = CommandLine.arguments
guard args.count >= 4, let pid = Int32(args[1]), let seconds = Double(args[3]) else {
    FileHandle.standardError.write("usage: record.swift <pid> <out.mov> <seconds> [stop-file]\n".data(using: .utf8)!)
    exit(2)
}
let out = URL(fileURLWithPath: args[2])
let stopFile = args.count > 4 ? args[4] : nil
func fail(_ why: String) -> Never { FileHandle.standardError.write("record: \(why)\n".data(using: .utf8)!); exit(1) }

final class Recorder: NSObject, SCStreamOutput {
    let writer: AVAssetWriter
    let input: AVAssetWriterInput
    var started = false
    var firstEpoch = 0.0
    var frames = 0
    init(width: Int, height: Int) throws {
        try? FileManager.default.removeItem(at: out)
        writer = try AVAssetWriter(outputURL: out, fileType: .mov)
        input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: width, AVVideoHeightKey: height,
            // Terminal text blurs under heavy compression; the render step compresses again anyway.
            AVVideoCompressionPropertiesKey: [AVVideoAverageBitRateKey: 40_000_000, AVVideoExpectedSourceFrameRateKey: 60],
        ])
        input.expectsMediaDataInRealTime = true
        writer.add(input)
    }
    func stream(_ stream: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen, buffer.isValid,
              let attachments = CMSampleBufferGetSampleAttachmentsArray(buffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let raw = attachments.first?[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete else { return }
        let pts = CMSampleBufferGetPresentationTimeStamp(buffer)
        if !started {
            writer.startWriting()
            writer.startSession(atSourceTime: pts)
            // pts is on the host clock: how long ago it was, taken off the wall clock now.
            let ago = CMTimeGetSeconds(CMClockGetTime(CMClockGetHostTimeClock())) - CMTimeGetSeconds(pts)
            firstEpoch = Date().timeIntervalSince1970 - ago
            started = true
        }
        if input.isReadyForMoreMediaData { input.append(buffer); frames += 1 }
    }
}

// ScreenCaptureKit needs this process's window-server connection up first.
_ = NSApplication.shared
let sem = DispatchSemaphore(value: 0)
var recorder: Recorder!
var stream: SCStream!
Task {
    do {
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard let window = content.windows.filter({ $0.owningApplication?.processID == pid && $0.windowLayer == 0 }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }) else { fail("no on-screen window of pid \(pid)") }
        let filter = SCContentFilter(desktopIndependentWindow: window)
        let scale = Double(filter.pointPixelScale)
        let config = SCStreamConfiguration()
        config.width = Int(window.frame.width * scale)
        config.height = Int(window.frame.height * scale)
        config.minimumFrameInterval = CMTime(value: 1, timescale: 60)
        config.showsCursor = true
        config.capturesAudio = false
        config.queueDepth = 8
        recorder = try Recorder(width: config.width, height: config.height)
        stream = SCStream(filter: filter, configuration: config, delegate: nil)
        try stream.addStreamOutput(recorder, type: .screen, sampleHandlerQueue: DispatchQueue(label: "frames"))
        try await stream.startCapture()
        let end = Date().addingTimeInterval(seconds)
        while Date() < end {
            if let s = stopFile, FileManager.default.fileExists(atPath: s) { break }
            try await Task.sleep(nanoseconds: 50_000_000)
        }
        try await stream.stopCapture()
        guard recorder.started else { fail("no frames arrived") }
        recorder.input.markAsFinished()
        await recorder.writer.finishWriting()
        let meta: [String: Any] = ["first_frame_epoch": recorder.firstEpoch, "frames": recorder.frames, "window": [window.frame.width, window.frame.height], "scale": scale]
        try JSONSerialization.data(withJSONObject: meta).write(to: URL(fileURLWithPath: out.path + ".json"))
        print("recorded \(recorder.frames) frames to \(out.path)")
    } catch { fail("\(error)") }
    sem.signal()
}
sem.wait()
