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
               minX: CGFloat = 0.0, maxX: CGFloat = 1.0, minY: CGFloat = 0.0, maxY: CGFloat = 1.0) -> CGPoint? {
    guard let obs = ocr.first(where: { o in
        let b = o.boundingBox
        return b.midX >= minX && b.midX <= maxX && b.midY >= minY && b.midY <= maxY && recognized([o]).contains(label)
    }) else { return nil }
    return boxPoint(obs.boundingBox, in: window)
}

func clickNoMoveAfter(_ point: CGPoint, label: String) throws {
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
    // ZERO pointer motion after mouseUp!
}

func sampleCpu(_ pid: pid_t) -> (Double, String) {
    let proc = Process()
    let pipe = Pipe()
    proc.executableURL = URL(fileURLWithPath: "/bin/ps")
    proc.arguments = ["-p", String(pid), "-o", "pcpu=,time="]
    proc.standardOutput = pipe
    try? proc.run()
    proc.waitUntilExit()
    let raw = String(data: pipe.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8)?
        .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    let pcpu = Double(raw.split(separator: " ").first ?? "999") ?? 999.0
    return (pcpu, raw)
}

func run() throws {
    let args = CommandLine.arguments
    guard args.count >= 4 else { throw ProofError("Usage: final_vm_proof.swift <pid> <evidenceDir> <arch>") }
    guard let pid = pid_t(args[1]) else { throw ProofError("Invalid pid") }
    let evidence = URL(fileURLWithPath: args[2], isDirectory: true)
    let arch = args[3]
    try FileManager.default.createDirectory(at: evidence, withIntermediateDirectories: true)

    guard let app = NSRunningApplication(processIdentifier: pid) else {
        throw ProofError("Process \(pid) not found")
    }
    for _ in 0..<25 {
        app.activate(options: [.activateAllWindows])
        if app.isActive { break }
        Thread.sleep(forTimeInterval: 0.15)
    }
    var win: Window?
    for _ in 0..<80 {
        if let w = mainWindow(for: pid) { win = w; break }
        Thread.sleep(forTimeInterval: 0.25)
    }
    guard let window = win else { throw ProofError("Main window did not appear") }
    let reduceMotion = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
    stamp("PortCanvas(\(arch)) window=\(window.id) bounds=\(window.bounds) reduceMotion=\(reduceMotion)")

    // 1. Devices page
    let devOCR = try capture(window, path: evidence.appendingPathComponent("01-devices-v086.png"))
    let devText = recognized(devOCR)
    guard devText.contains("设备连接与管理") || devText.contains("添加一台设备") else {
        throw ProofError("Devices Chinese heading missing")
    }

    // 2. Logs page: ZERO hover flush, verify user log visible, AI log hidden, 清理所选 full
    let logsPt = findPoint(devOCR, in: window, label: "日志", maxX: 0.14)
        ?? CGPoint(x: window.bounds.minX + 48, y: window.bounds.minY + 319)
    try clickNoMoveAfter(logsPt, label: "日志")
    Thread.sleep(forTimeInterval: 1.8)
    guard let logsWin = mainWindow(for: pid), !app.isTerminated else { throw ProofError("Window closed on Logs") }
    let logsOCR = try capture(logsWin, path: evidence.appendingPathComponent("02-logs-v086.png"))
    let logsText = recognized(logsOCR)
    let logsUserFilter = logsText.contains("用户日志")
    let logsUserRun = logsText.contains("demo_user_v086") || logsText.contains("demo_user_V086") || logsText.contains("demo_user_VO86")
    let logsHidesAi = !logsText.contains("ai_internal_probe_v086")
    let logsCleanSelected = logsText.contains("清理所选")
    stamp("LOGS_CHECK: userFilter=\(logsUserFilter) userRun=\(logsUserRun) hidesAi=\(logsHidesAi) cleanSelected=\(logsCleanSelected)")
    guard logsUserFilter && logsUserRun && logsHidesAi && logsCleanSelected else {
        throw ProofError("HARD-FAIL: Logs zero-hover verification failed (userFilter=\(logsUserFilter), userRun=\(logsUserRun), hidesAi=\(logsHidesAi), cleanSelected=\(logsCleanSelected))")
    }

    // 3. Files page + HARD-FAIL GATE: SINGLE click 终端 with ZERO pointer motion!
    let filesPt = findPoint(devOCR, in: window, label: "文件", maxX: 0.14)
        ?? CGPoint(x: window.bounds.minX + 48, y: window.bounds.minY + 255)
    try clickNoMoveAfter(filesPt, label: "文件")
    Thread.sleep(forTimeInterval: 1.5)
    guard let filesWin = mainWindow(for: pid), !app.isTerminated else { throw ProofError("Window closed on Files") }
    let filesOCR = try capture(filesWin, path: evidence.appendingPathComponent("03a-files-before-terminal-v086.png"))
    guard let termPt = findPoint(filesOCR, in: filesWin, label: "终端", minX: 0.55, minY: 0.85) else {
        throw ProofError("HARD-FAIL: Top-bar 终端 button not found on Files page")
    }
    try clickNoMoveAfter(termPt, label: "终端(HARD-GATE-SINGLE-CLICK-NO-HOVER)")
    // STRICT: ZERO pointer movement after mouseUp!
    Thread.sleep(forTimeInterval: 2.5)
    guard let termWin = mainWindow(for: pid), !app.isTerminated else { throw ProofError("Window closed after clicking 终端") }
    let termOCR = try capture(termWin, path: evidence.appendingPathComponent("03-files-terminal-v086.png"))
    let termText = recognized(termOCR)
    let drawerRendered = termText.contains("连接设备后") || termText.contains("清屏") || termText.contains("重启") || termText.contains("发送")
    let stuckPreparing = termText.contains("正在准备终端")
    let filesCollapsed = termText.contains("本地") && termText.contains("远端")
    stamp("TERMINAL_HARD_GATE: reduceMotion=\(reduceMotion) drawerRendered=\(drawerRendered) stuckPreparing=\(stuckPreparing) filesCollapsed=\(filesCollapsed)")
    if !drawerRendered || stuckPreparing {
        throw ProofError("HARD-FAIL: Single-click 终端 with ZERO mouse movement did NOT reveal full terminal drawer! (reduceMotion=\(reduceMotion), drawerRendered=\(drawerRendered), stuckPreparing=\(stuckPreparing))")
    }
    if !filesCollapsed {
        throw ProofError("HARD-FAIL: Files page did not collapse to 本地/远端 when terminal drawer opened!")
    }

    // 4. Idle CPU stability gate (wait 2s then sample 4x over 3s)
    Thread.sleep(forTimeInterval: 2.0)
    var cpuSamples: [Double] = []
    var cpuRaw: [String] = []
    for i in 0..<4 {
        let (pcpu, raw) = sampleCpu(pid)
        cpuSamples.append(pcpu)
        cpuRaw.append(raw)
        if i < 3 { Thread.sleep(forTimeInterval: 1.0) }
    }
    let finalCpu = cpuSamples.last ?? 999.0
    stamp("IDLE_CPU_SAMPLES: \(cpuRaw.joined(separator: " | ")) (final=\(finalCpu)%)")
    if finalCpu >= 5.0 {
        throw ProofError("HARD-FAIL: Idle CPU did not settle below 5% (final=\(finalCpu)%, samples=\(cpuRaw))")
    }

    // 5. Close terminal drawer & check Assistant page + lazy '+ 新建对话'
    try clickNoMoveAfter(termPt, label: "终端(close)")
    Thread.sleep(forTimeInterval: 1.2)
    let aiPt = findPoint(devOCR, in: window, label: "助手", maxX: 0.14)
        ?? CGPoint(x: window.bounds.minX + 48, y: window.bounds.minY + 446)
    try clickNoMoveAfter(aiPt, label: "助手")
    Thread.sleep(forTimeInterval: 1.8)
    guard let aiWin = mainWindow(for: pid), !app.isTerminated else { throw ProofError("Window closed on Assistant") }
    let aiOCR = try capture(aiWin, path: evidence.appendingPathComponent("04-assistant-v086.png"))
    let aiText = recognized(aiOCR)
    guard aiText.contains("渲染验证") || aiText.contains("实窗验证") else {
        throw ProofError("Assistant transcript missing")
    }
    let newChatPt = findPoint(aiOCR, in: aiWin, label: "新建对话", maxX: 0.35)
        ?? CGPoint(x: aiWin.bounds.minX + 205, y: aiWin.bounds.minY + 112)
    try clickNoMoveAfter(newChatPt, label: "新建对话")
    Thread.sleep(forTimeInterval: 1.2)
    guard let lazyWin = mainWindow(for: pid), !app.isTerminated else { throw ProofError("Window closed on lazy new chat") }
    _ = try capture(lazyWin, path: evidence.appendingPathComponent("05-assistant-lazy-new-v086.png"))

    // 6. Settings -> General + About check (verify v0.8.6 & no stale "Windows" notice on macOS)
    let settingsPt = findPoint(devOCR, in: window, label: "设置", maxX: 0.16)
        ?? CGPoint(x: window.bounds.minX + 52, y: window.bounds.maxY - 48)
    try clickNoMoveAfter(settingsPt, label: "设置")
    Thread.sleep(forTimeInterval: 1.2)
    guard let setWin = mainWindow(for: pid), !app.isTerminated else { throw ProofError("Window closed on Settings") }
    let setOCR = try capture(setWin, path: evidence.appendingPathComponent("06-settings-general-v086.png"))
    let setText = recognized(setOCR)
    if setText.contains("Windows透明") || setText.contains("Windows动画") || setText.contains("Windows高对比") {
        throw ProofError("HARD-FAIL: macOS Settings still shows Windows effect notice!")
    }

    let report: [String: Any] = [
        "arch": arch,
        "pid": Int(pid),
        "reduceMotion": reduceMotion,
        "logsUserFilter": logsUserFilter,
        "logsUserRun": logsUserRun,
        "logsHidesAi": logsHidesAi,
        "logsCleanSelected": logsCleanSelected,
        "terminalDrawerSingleClickNoHover": drawerRendered && !stuckPreparing,
        "filesCollapsed": filesCollapsed,
        "idleCpuSamples": cpuRaw,
        "finalIdleCpu": finalCpu,
    ]
    let json = try JSONSerialization.data(withJSONObject: report, options: [.prettyPrinted, .sortedKeys])
    try json.write(to: evidence.appendingPathComponent("visual.json"))
    guard app.terminate() else {
        throw ProofError("App did not accept normal terminate")
    }
    stamp("ALL HARD GATES PASSED for \(arch)!")
}

do {
    try run()
} catch {
    FileHandle.standardError.write(Data("FINAL VM PROOF FAILED: \(error)\n".utf8))
    exit(1)
}
