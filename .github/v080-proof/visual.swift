import AppKit
import CoreFoundation
import CoreGraphics
import Foundation
import Vision

struct ProofError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

struct Window {
    let id: Int
    let bounds: CGRect
}

func mainWindow(for pid: pid_t) -> Window? {
    guard let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                                    kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    for entry in windows {
        guard entry[kCGWindowOwnerPID as String] as? Int == Int(pid),
              entry[kCGWindowLayer as String] as? Int == 0,
              let id = entry[kCGWindowNumber as String] as? Int,
              let rect = entry[kCGWindowBounds as String] as? NSDictionary,
              let bounds = CGRect(dictionaryRepresentation: rect as CFDictionary),
              bounds.width >= 900, bounds.height >= 600 else { continue }
        return Window(id: id, bounds: bounds)
    }
    return nil
}

func capture(_ window: Window, path: URL) throws -> [VNRecognizedTextObservation] {
    let capture = Process()
    capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    capture.arguments = ["-x", "-o", "-l", String(window.id), path.path]
    try capture.run()
    capture.waitUntilExit()
    let fileSize = (try? path.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
    guard capture.terminationStatus == 0, fileSize > 20_000 else {
        throw ProofError("Cannot capture the running PortCanvas window \(window.id)")
    }
    let ocr = VNRecognizeTextRequest()
    ocr.recognitionLevel = .accurate
    ocr.recognitionLanguages = ["zh-Hans", "en-US"]
    try VNImageRequestHandler(url: path, options: [:]).perform([ocr])
    let results = ocr.results ?? []
    print("\(path.lastPathComponent): \(results.compactMap { $0.topCandidates(1).first?.string }.joined(separator: " | "))")
    return results
}

func recognized(_ results: [VNRecognizedTextObservation]) -> String {
    results.compactMap { $0.topCandidates(1).first?.string }.joined().filter { !$0.isWhitespace }
}

func click(_ point: CGPoint) throws {
    guard let down = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown,
                             mouseCursorPosition: point, mouseButton: .left),
          let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp,
                           mouseCursorPosition: point, mouseButton: .left) else {
        throw ProofError("Cannot construct pointer events for the VM")
    }
    down.post(tap: .cghidEventTap)
    Thread.sleep(forTimeInterval: 0.12)
    up.post(tap: .cghidEventTap)
}

func run() throws {
    let args = CommandLine.arguments
    guard args.count == 3, let pid = pid_t(args[1]) else { throw ProofError("Expected app PID and evidence folder") }
    let evidence = URL(fileURLWithPath: args[2], isDirectory: true)
    var ready: Window?
    for _ in 0..<30 {
        if let window = mainWindow(for: pid) { ready = window; break }
        Thread.sleep(forTimeInterval: 0.75)
    }
    guard let window = ready, let app = NSRunningApplication(processIdentifier: pid),
          !app.isTerminated else { throw ProofError("Packaged PortCanvas main window did not appear for PID \(pid)") }
    print("PortCanvas window \(window.id), bounds \(window.bounds), capture access \(CGPreflightScreenCaptureAccess())")
    _ = app.activate(options: [.activateIgnoringOtherApps])
    Thread.sleep(forTimeInterval: 2)
    let deviceOCR = try capture(window, path: evidence.appendingPathComponent("01-unified-titlebar-devices.png"))
    guard recognized(deviceOCR).contains("设备连接") else {
        throw ProofError("Chinese device heading was not detected in the packaged application window")
    }

    let nav = deviceOCR.first { item in
        item.boundingBox.midX < 0.14 && recognized([item]).contains("助手")
    }?.boundingBox
    let point = nav.map {
        CGPoint(x: window.bounds.minX + window.bounds.width * $0.midX,
                y: window.bounds.minY + window.bounds.height * (1 - $0.midY))
    } ?? CGPoint(x: window.bounds.minX + 58, y: window.bounds.minY + 418)
    try click(point)
    Thread.sleep(forTimeInterval: 3)
    guard let assistantWindow = mainWindow(for: pid), !app.isTerminated else {
        throw ProofError("PortCanvas window closed while entering the Assistant")
    }
    let assistant = try capture(assistantWindow, path: evidence.appendingPathComponent("02-assistant-chinese.png"))
    let text = recognized(assistant)
    guard text.contains("中文渲染验证"), text.contains("原生助手") else {
        throw ProofError("Assistant navigation or Chinese transcript rendering was not verified")
    }
    let report: [String: Any] = [
        "pid": Int(pid), "windowId": assistantWindow.id,
        "widthPoints": assistantWindow.bounds.width, "heightPoints": assistantWindow.bounds.height,
        "deviceChineseHeading": true, "assistantTranscript": true,
    ]
    let json = try JSONSerialization.data(withJSONObject: report, options: [.prettyPrinted, .sortedKeys])
    try json.write(to: evidence.appendingPathComponent("visual.json"))
    guard app.terminate() else { throw ProofError("The packaged application did not accept a normal quit") }
}

do {
    try run()
} catch {
    FileHandle.standardError.write(Data("Visual proof failed: \(error)\n".utf8))
    exit(1)
}
