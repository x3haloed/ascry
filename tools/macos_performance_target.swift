// macOS-only deterministic visual workload. No capture/input privacy permissions.
// Usage: performance-target STATE_JSON. Each phase lasts 12 seconds, then idle.
// Idle has no frame timer; phase transitions originate on the host without input.
import Cocoa

final class PerformanceTarget: NSView {
    let output: URL
    let phases: [Int]
    var phase = 0
    var frameIndex = 0
    var clicks = 0
    var keys = 0
    var drags = 0
    var scrolls = 0
    var frameTimer: Timer?
    var phaseStarted = Date()
    init(output: URL, fixedFPS: Int?) {
        self.output = output
        phases = fixedFPS.map { [$0] } ?? [0, 24, 30, 60, 0]
        super.init(frame: NSRect(x: 0, y: 0, width: 1100, height: 720))
    }
    required init?(coder: NSCoder) { fatalError() }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func mouseDown(with event: NSEvent) {
        clicks += 1
        needsDisplay = true
        record()
    }
    override func keyDown(with event: NSEvent) {
        keys += 1
        record()
    }
    override func mouseDragged(with event: NSEvent) {
        drags += 1
        record()
    }
    override func scrollWheel(with event: NSEvent) {
        scrolls += 1
        record()
    }
    func record() {
        var info: [String: Any] = ["phase": phase, "source_fps": phases[phase],
            "frame": frameIndex, "clicks": clicks, "keys": keys,
            "drags": drags, "scrolls": scrolls, "wall_time": Date().timeIntervalSince1970,
            "phase_started": phaseStarted.timeIntervalSince1970,
            "pid": ProcessInfo.processInfo.processIdentifier]
        if let window = window, let screen = NSScreen.screens.first {
            let marker = window.convertToScreen(convert(NSRect(x: 50, y: bounds.height - 50, width: 0, height: 0), to: nil))
            info["screen"] = ["width":screen.frame.width, "height":screen.frame.height]
            info["marker"] = ["x":marker.minX - screen.frame.minX, "y":screen.frame.maxY - marker.minY]
        }
        if let data = try? JSONSerialization.data(withJSONObject: info, options: [.sortedKeys]) {
            try? data.write(to: output, options: .atomic)
        }
    }
    func startPhase() {
        frameTimer?.invalidate()
        frameTimer = nil
        frameIndex = 0
        phaseStarted = Date()
        record()
        needsDisplay = true
        let fps = phases[phase]
        if fps > 0 {
            let timer = Timer(timeInterval: 1.0 / Double(fps), repeats: true) { [weak self] _ in
                guard let self = self else { return }
                self.frameIndex += 1
                self.needsDisplay = true
                // Bound observation IO to once per second, independent of cadence.
                if self.frameIndex % fps == 0 { self.record() }
            }
            RunLoop.main.add(timer, forMode: .common)
            frameTimer = timer
        }
        if phase + 1 < phases.count {
            DispatchQueue.main.asyncAfter(deadline: .now() + 12) { [weak self] in
                guard let self = self else { return }
                self.phase += 1
                self.startPhase()
            }
        }
    }
    override func draw(_ dirtyRect: NSRect) {
        NSColor(calibratedWhite: 0.1, alpha: 1).setFill()
        bounds.fill()
        // Moving bars exercise broad damage without a random high-entropy image.
        let offset = CGFloat((frameIndex * 8) % 240)
        NSColor.systemTeal.setFill()
        for x in stride(from: -240, through: Int(bounds.width) + 240, by: 240) {
            NSRect(x: CGFloat(x) + offset, y: 0, width: 100, height: bounds.height - 190).fill()
        }
        // An opaque marker changes on every phase or click for decoded-image probes.
        let marker = (phase + clicks) % 2 == 0 ? NSColor.red : NSColor.blue
        marker.setFill()
        NSRect(x: 20, y: bounds.height - 80, width: 60, height: 60).fill()
        let label = "Ascry performance target — phase \(phase): \(phases[phase]) FPS\n" +
            "Readable text: AaBb 0123456789 {} [] () — clicks \(clicks)\n" +
            "Timer cadence is requested; verify actual captured/presented cadence separately."
        (label as NSString).draw(at: NSPoint(x: 100, y: bounds.height - 150), withAttributes: [
            .font: NSFont.monospacedSystemFont(ofSize: 20, weight: .regular),
            .foregroundColor: NSColor.white])
    }
}
guard CommandLine.arguments.count >= 2 else {
    fputs("usage: performance-target STATE_JSON [0|24|30|60] [--cover-desktop]\n", stderr)
    exit(2)
}
var fixedFPS: Int? = nil
var coverDesktop = false
for option in CommandLine.arguments.dropFirst(2) {
    if option == "--cover-desktop" { coverDesktop = true }
    else if let fps = Int(option), [0,24,30,60].contains(fps), fixedFPS == nil { fixedFPS = fps }
    else { fputs("invalid performance target option\n", stderr); exit(2) }
}
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let view = PerformanceTarget(output: URL(fileURLWithPath: CommandLine.arguments[1]), fixedFPS: fixedFPS)
let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 1100, height: 720),
    styleMask: [.titled, .closable], backing: .buffered, defer: false)
window.title = "Ascry Performance Target"
window.contentView = view
if coverDesktop, let screen = NSScreen.screens.first { window.setFrame(screen.visibleFrame, display: true) }
window.makeFirstResponder(view)
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
view.startPhase()
app.run()
