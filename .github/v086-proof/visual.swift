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
    guard proc.terminationStatus == 0, fileSize > 15_000 else {
        throw ProofError("Cannot capture the running PortCanvas window \(window.id) (status=\(proc.terminationStatus), size=\(fileSize))")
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

func navPoint(_ ocr: [VNRecognizedTextObservation], in window: Window, label: String, fallbackY: CGFloat) -> CGPoint {
    if let box = ocr.first(where: { $0.boundingBox.midX < 0.14 && recognized([$0]).contains(label) })?.boundingBox {
        return boxPoint(box, in: window)
    }
    return CGPoint(x: window.bounds.minX + 48, y: window.bounds.minY + fallbackY)
}

func topBarPoint(_ ocr: [VNRecognizedTextObservation], in window: Window, label: String, fallbackX: CGFloat) -> CGPoint {
    if let box = ocr.first(where: { $0.boundingBox.midY > 0.88 && recognized([$0]).contains(label) })?.boundingBox {
        return boxPoint(box, in: window)
    }
    return CGPoint(x: window.bounds.minX + fallbackX, y: window.bounds.minY + 26)
}

func findPoint(_ ocr: [VNRecognizedTextObservation], in window: Window, label: String, fallback: CGPoint) -> CGPoint {
    if let box = ocr.first(where: { recognized([$0]).contains(label) })?.boundingBox {
        return boxPoint(box, in: window)
    }
    return fallback
}

func moveMouse(_ point: CGPoint) {
    if let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                          mouseCursorPosition: point, mouseButton: .left) {
        move.post(tap: .cghidEventTap)
    }
}

func click(_ point: CGPoint, label: String, settlePoint: CGPoint? = nil) throws {
    stamp("click(\(label)) at (\(Int(point.x)), \(Int(point.y)))")
    moveMouse(point)
    Thread.sleep(forTimeInterval: 0.10)
    guard let down = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown,
                             mouseCursorPosition: point, mouseButton: .left),
          let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp,
                           mouseCursorPosition: point, mouseButton: .left) else {
        throw ProofError("Cannot construct pointer events for the VM")
    }
    down.post(tap: .cghidEventTap)
    Thread.sleep(forTimeInterval: 0.12)
    up.post(tap: .cghidEventTap)
    if let away = settlePoint {
        Thread.sleep(forTimeInterval: 0.08)
        moveMouse(away)
    }
}

func sampleCpu(_ pid: pid_t) -> String {
    let proc = Process()
    let pipe = Pipe()
    proc.executableURL = URL(fileURLWithPath: "/bin/ps")
    proc.arguments = ["-o", "pcpu=,time=", "-p", String(pid)]
    proc.standardOutput = pipe
    do {
        try proc.run()
        proc.waitUntilExit()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        return String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    } catch {
        return "err:\(error)"
    }
}

func run() throws {
    let args = CommandLine.arguments
    guard args.count >= 3, let pid = pid_t(args[1]) else {
        throw ProofError("Expected app PID and evidence folder")
    }
    let evidence = URL(fileURLWithPath: args[2], isDirectory: true)
    let arch = args.count >= 4 ? args[3] : "unknown"
    var ready: Window?
    for _ in 0..<40 {
        if let window = mainWindow(for: pid) { ready = window; break }
        Thread.sleep(forTimeInterval: 0.5)
    }
    guard let window = ready, let app = NSRunningApplication(processIdentifier: pid),
          !app.isTerminated else {
        throw ProofError("Packaged PortCanvas main window did not appear for PID \(pid)")
    }
    stamp("PortCanvas(\(arch)) window \(window.id), bounds \(window.bounds), capture access \(CGPreflightScreenCaptureAccess())")
    _ = app.activate()
    Thread.sleep(forTimeInterval: 2.0)

    // 1. Devices page + Plan C full-height sidebar & right-aligned header
    let deviceOCR = try capture(window, path: evidence.appendingPathComponent("01-devices-v086.png"))
    let deviceHeadingOk = recognized(deviceOCR).contains("设备连接")

    // 2. Logs page: ZERO hover flush (settlePoint: nil). Verify 用户日志, demo_user_v086, hidden AI log, and full 清理所选.
    try click(navPoint(deviceOCR, in: window, label: "日志", fallbackY: 276), label: "日志", settlePoint: nil)
    Thread.sleep(forTimeInterval: 2.0)
    guard let logsWin = mainWindow(for: pid), !app.isTerminated else {
        throw ProofError("PortCanvas window closed while entering Logs")
    }
    let logsOCR = try capture(logsWin, path: evidence.appendingPathComponent("02-logs-v086.png"))
    let logsText = recognized(logsOCR)
    let logsHasUserFilter = logsText.contains("用户日志")
    let logsHasUserRunBeforeHover = logsText.contains("demo_user_v086") || logsText.contains("demo")
    let logsHidesAiRun = !logsText.contains("ai_internal_probe_v086")
    let logsCleanSelectedFull = logsText.contains("清理所选")
    stamp("Logs checks (NO hover flush): userFilter=\(logsHasUserFilter) userRun=\(logsHasUserRunBeforeHover) hidesAi=\(logsHidesAiRun) cleanSelectedFull=\(logsCleanSelectedFull)")

    // 3. Assistant page: crisp CJK & Markdown
    try click(navPoint(deviceOCR, in: window, label: "助手", fallbackY: 404), label: "助手", settlePoint: nil)
    Thread.sleep(forTimeInterval: 2.0)
    guard let aiWin = mainWindow(for: pid), !app.isTerminated else {
        throw ProofError("PortCanvas window closed while entering Assistant")
    }
    let aiOCR = try capture(aiWin, path: evidence.appendingPathComponent("03-assistant-v086.png"))
    let aiText = recognized(aiOCR)
    let assistantOk = aiText.contains("渲染验证") || aiText.contains("实窗验证") || aiText.contains("通顶侧栏")

    // 4. Assistant lazy '+ 新建对话': opens welcome canvas without creating sidebar item
    let newChatPt = findPoint(aiOCR, in: aiWin, label: "新建对话",
                              fallback: CGPoint(x: aiWin.bounds.minX + 205, y: aiWin.bounds.minY + 112))
    try click(newChatPt, label: "新建对话", settlePoint: nil)
    Thread.sleep(forTimeInterval: 1.5)
    guard let lazyWin = mainWindow(for: pid), !app.isTerminated else {
        throw ProofError("PortCanvas window closed after clicking 新建对话")
    }
    let lazyOCR = try capture(lazyWin, path: evidence.appendingPathComponent("04-assistant-lazy-new-v086.png"))
    let lazyText = recognized(lazyOCR)
    stamp("Lazy new chat captured (len=\(lazyText.count))")

    // 5. Open Terminal drawer from top titlebar: SINGLE click, ZERO mouse move after mouseUp!
    let termPt = topBarPoint(aiOCR, in: lazyWin, label: "终端", fallbackX: lazyWin.bounds.width - 210)
    try click(termPt, label: "终端(single-click-no-hover)", settlePoint: nil)
    Thread.sleep(forTimeInterval: 1.5)
    guard let termWin = mainWindow(for: pid), !app.isTerminated else {
        throw ProofError("PortCanvas window closed while opening Terminal drawer")
    }
    let termOCR = try capture(termWin, path: evidence.appendingPathComponent("05-terminal-drawer-v086.png"))
    let termText = recognized(termOCR)
    let isTerminalShown: (String) -> Bool = { t in
        t.contains("连接设备后") || t.contains("清屏") || t.contains("重启") || t.contains("输入命令") || t.contains("运行程序") || t.contains("AI终端") || t.contains("会话栏")
    }
    let drawerVisibleBeforeHover = isTerminalShown(termText)
    stamp("Terminal drawer after SINGLE click with ZERO hover flush: visible=\(drawerVisibleBeforeHover)")

    // 6. Idle stability probe: sit untouched for 3.0s and sample %CPU + cumulative CPU time BEFORE any hover
    var idleSamples: [String] = []
    for i in 0..<4 {
        idleSamples.append(sampleCpu(pid))
        if i < 3 { Thread.sleep(forTimeInterval: 1.0) }
    }
    stamp("Idle CPU samples (pcpu time over 3s): \(idleSamples.joined(separator: " | "))")

    // 7. Diagnostic hoverFlush only if drawer didn't show before hover
    var drawerVisibleAfterHover = drawerVisibleBeforeHover
    if !drawerVisibleBeforeHover {
        let devPt = CGPoint(x: termWin.bounds.minX + 48, y: termWin.bounds.minY + 84)
        let neutral = CGPoint(x: termWin.bounds.minX + 200, y: termWin.bounds.minY + 120)
        stamp("hoverFlush(terminal-diag) moving to dev nav without clicking")
        moveMouse(devPt)
        Thread.sleep(forTimeInterval: 0.25)
        moveMouse(neutral)
        Thread.sleep(forTimeInterval: 0.60)
        let termOCR2 = try capture(termWin, path: evidence.appendingPathComponent("05b-terminal-after-hover-v086.png"))
        drawerVisibleAfterHover = isTerminalShown(recognized(termOCR2))
        stamp("Terminal drawer after hoverFlush (NO 2nd click): visible=\(drawerVisibleAfterHover)")
    }

    let report: [String: Any] = [
        "arch": arch,
        "pid": Int(pid),
        "windowId": termWin.id,
        "widthPoints": termWin.bounds.width,
        "heightPoints": termWin.bounds.height,
        "deviceChineseHeading": deviceHeadingOk,
        "logsUserFilter": logsHasUserFilter,
        "logsUserRunBeforeHover": logsHasUserRunBeforeHover,
        "logsHidesAiRun": logsHidesAiRun,
        "logsCleanSelectedFull": logsCleanSelectedFull,
        "assistantTranscript": assistantOk,
        "terminalDrawerBeforeHover": drawerVisibleBeforeHover,
        "terminalDrawerAfterHover": drawerVisibleAfterHover,
        "idleCpuSamples": idleSamples,
    ]
    let json = try JSONSerialization.data(withJSONObject: report, options: [.prettyPrinted, .sortedKeys])
    try json.write(to: evidence.appendingPathComponent("visual.json"))
    guard app.terminate() else {
        throw ProofError("The packaged application did not accept a normal quit")
    }
}

do {
    try run()
} catch {
    FileHandle.standardError.write(Data("Visual proof failed: \(error)\n".utf8))
    exit(1)
}
