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

let t0 = Date()
func stamp(_ msg: String) {
    let ms = Int(Date().timeIntervalSince(t0) * 1000)
    print("[+\(ms)ms] \(msg)")
    fflush(stdout)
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
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    proc.arguments = ["-x", "-o", "-l", String(window.id), path.path]
    try proc.run()
    proc.waitUntilExit()
    let fileSize = (try? path.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
    guard proc.terminationStatus == 0, fileSize > 10_000 else {
        throw ProofError("Cannot capture window \(window.id) (status=\(proc.terminationStatus), size=\(fileSize))")
    }
    let ocr = VNRecognizeTextRequest()
    ocr.recognitionLevel = .accurate
    ocr.recognitionLanguages = ["zh-Hans", "en-US"]
    try VNImageRequestHandler(url: path, options: [:]).perform([ocr])
    let results = ocr.results ?? []
    let summary = results.compactMap { $0.topCandidates(1).first?.string }.joined(separator: " | ")
    stamp("\(path.lastPathComponent) (\(fileSize)B): \(summary)")
    return results
}

func recognized(_ results: [VNRecognizedTextObservation]) -> String {
    results.compactMap { $0.topCandidates(1).first?.string }.joined().filter { !$0.isWhitespace }
}

func boxPoint(_ box: CGRect, in window: Window) -> CGPoint {
    CGPoint(
        x: window.bounds.minX + window.bounds.width * box.midX,
        y: window.bounds.minY + window.bounds.height * (1 - box.midY)
    )
}

func findPoint(_ ocr: [VNRecognizedTextObservation], in window: Window, label: String,
               minX: CGFloat = 0.0, maxX: CGFloat = 1.0, minY: CGFloat = 0.0, maxY: CGFloat = 1.0,
               preferLast: Bool = false) -> CGPoint? {
    let matches = ocr.filter { obs in
        let b = obs.boundingBox
        return b.midX >= minX && b.midX <= maxX && b.midY >= minY && b.midY <= maxY && recognized([obs]).contains(label)
    }
    guard let pick = preferLast ? matches.last : matches.first else { return nil }
    return boxPoint(pick.boundingBox, in: window)
}

func click(_ point: CGPoint, label: String) throws {
    stamp("click(\(label)) at (\(Int(point.x)), \(Int(point.y)))")
    guard let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left),
          let down = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: point, mouseButton: .left),
          let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: point, mouseButton: .left) else {
        throw ProofError("Cannot create CGEvent")
    }
    move.post(tap: .cghidEventTap)
    Thread.sleep(forTimeInterval: 0.12)
    down.post(tap: .cghidEventTap)
    Thread.sleep(forTimeInterval: 0.08)
    up.post(tap: .cghidEventTap)
}

func waitForWindow(pid: pid_t, seconds: Double) -> Window? {
    let deadline = Date().addingTimeInterval(seconds)
    while Date() < deadline {
        if let w = mainWindow(for: pid) { return w }
        Thread.sleep(forTimeInterval: 0.25)
    }
    return nil
}

func run() throws {
    let args = CommandLine.arguments
    guard args.count >= 4 else { throw ProofError("Usage: update_probe.swift <mode:update|reduce-motion> <pid> <evidenceDir>") }
    let mode = args[1]
    guard let pid = pid_t(args[2]) else { throw ProofError("Invalid pid") }
    let evidence = URL(fileURLWithPath: args[3], isDirectory: true)
    try FileManager.default.createDirectory(at: evidence, withIntermediateDirectories: true)

    guard let app = NSRunningApplication(processIdentifier: pid) else {
        throw ProofError("Process \(pid) not found")
    }
    app.activate(options: [.activateAllWindows])
    guard let win = waitForWindow(pid: pid, seconds: 25) else {
        throw ProofError("Main window did not appear for pid \(pid)")
    }
    stamp("Window \(win.id) bounds=\(win.bounds), reduceMotion=\(NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)")

    if mode == "reduce-motion" {
        let ocr1 = try capture(win, path: evidence.appendingPathComponent("01-launch-rm.png"))
        let termPt = findPoint(ocr1, in: win, label: "终端", minX: 0.5, minY: 0.85)
            ?? CGPoint(x: win.bounds.minX + win.bounds.width - 210, y: win.bounds.minY + 34)
        try click(termPt, label: "终端(single-click-no-hover)")
        // ZERO mouse movement after mouseUp!
        Thread.sleep(forTimeInterval: 2.5)
        guard let win2 = mainWindow(for: pid) else { throw ProofError("Window closed after clicking 终端") }
        let ocr2 = try capture(win2, path: evidence.appendingPathComponent("02-terminal-rm-no-hover.png"))
        let t = recognized(ocr2)
        let fullDrawer = t.contains("连接设备后") || t.contains("清屏") || t.contains("重启") || t.contains("发送")
        let stuckPreparing = t.contains("正在准备终端")
        stamp("REDUCE_MOTION_TERMINAL_CHECK: fullDrawer=\(fullDrawer) stuckPreparing=\(stuckPreparing)")
        _ = app.terminate()
        if !fullDrawer || stuckPreparing {
            throw ProofError("FAIL: Terminal drawer did not render after single click under Reduce Motion (fullDrawer=\(fullDrawer), stuckPreparing=\(stuckPreparing))")
        }
        return
    }

    // Mode: update (real v0.8.4 -> v0.8.5 in-app update!)
    let ocr1 = try capture(win, path: evidence.appendingPathComponent("01-v084-launch.png"))
    let settingsPt = findPoint(ocr1, in: win, label: "设置", maxX: 0.16)
        ?? CGPoint(x: win.bounds.minX + 52, y: win.bounds.maxY - 48)
    try click(settingsPt, label: "设置")
    Thread.sleep(forTimeInterval: 1.5)
    let ocr2 = try capture(win, path: evidence.appendingPathComponent("02-v084-settings.png"))
    let aboutPt = findPoint(ocr2, in: win, label: "关于", maxX: 0.35)
        ?? CGPoint(x: win.bounds.minX + 200, y: win.bounds.minY + 230)
    try click(aboutPt, label: "关于")
    Thread.sleep(forTimeInterval: 2.0)

    var aboutOCR = try capture(win, path: evidence.appendingPathComponent("03-v084-about.png"))
    // Wait up to 20s if still checking
    for i in 0..<10 {
        let txt = recognized(aboutOCR)
        if txt.contains("下载更新") || txt.contains("失败") || txt.contains("错误") || txt.contains("当前已是最新") {
            break
        }
        if txt.contains("检查更新") && i == 0 {
            if let pt = findPoint(aboutOCR, in: win, label: "检查更新") {
                try click(pt, label: "检查更新")
            }
        }
        Thread.sleep(forTimeInterval: 2.0)
        aboutOCR = try capture(win, path: evidence.appendingPathComponent("03-v084-about-poll-\(i).png"))
    }
    let afterCheck = recognized(aboutOCR)
    stamp("AFTER_CHECK_TEXT: \(afterCheck)")

    if let dlPt = findPoint(aboutOCR, in: win, label: "下载更新") {
        try click(dlPt, label: "下载更新")
        var readyOCR = aboutOCR
        for i in 0..<30 {
            Thread.sleep(forTimeInterval: 2.0)
            readyOCR = try capture(win, path: evidence.appendingPathComponent("04-v084-dl-\(i).png"))
            let txt = recognized(readyOCR)
            if txt.contains("安装并重启") || txt.contains("失败") || txt.contains("重新下载") || txt.contains("无法") || txt.contains("错误") {
                stamp("AFTER_DOWNLOAD_TEXT: \(txt)")
                break
            }
        }
        if let instPt = findPoint(readyOCR, in: win, label: "安装并重启") {
            try click(instPt, label: "安装并重启(about)")
            Thread.sleep(forTimeInterval: 1.5)
            let modalOCR = try capture(win, path: evidence.appendingPathComponent("05-v084-confirm-modal.png"))
            // Modal confirm button is lower/rightmost "安装并重启"
            if let confirmPt = findPoint(modalOCR, in: win, label: "安装并重启", preferLast: true) {
                try click(confirmPt, label: "安装并重启(confirm)")
            } else {
                stamp("WARN: Could not find confirm button 安装并重启 in modal")
            }
            // Wait up to 45s to see if old app exits or shows an error!
            let deadline = Date().addingTimeInterval(45)
            var exited = false
            while Date() < deadline {
                if app.isTerminated {
                    exited = true
                    stamp("OLD v0.8.4 APP EXITED cleanly!")
                    break
                }
                Thread.sleep(forTimeInterval: 1.0)
            }
            if !exited {
                if let w = mainWindow(for: pid) {
                    let errOCR = try capture(w, path: evidence.appendingPathComponent("06-v084-still-running-error.png"))
                    stamp("OLD_APP_STILL_RUNNING_TEXT: \(recognized(errOCR))")
                }
            }
        }
    } else {
        stamp("NO 下载更新 button found!")
    }
}

do {
    try run()
} catch {
    FileHandle.standardError.write(Data("Probe error: \(error)\n".utf8))
    exit(1)
}
