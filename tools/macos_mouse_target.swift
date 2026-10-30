// Native target for tools/macos_mouse_trial.py. No capture or input-injection permission required.
import Cocoa

final class Target: NSView, NSWindowDelegate, NSTextViewDelegate, NSApplicationDelegate {
    var events: [[String: Any]] = []
    var square = NSRect(x: 80, y: 300, width: 100, height: 100)
    var dragging = false
    var grab = NSPoint.zero
    var dirty = true
    var clicks = 0
    let text = NSTextView(frame: NSRect(x: 400, y: 100, width: 450, height: 100))
    let output: URL
    init(output: URL) {
        self.output = output
        super.init(frame: NSRect(x: 0, y: 0, width: 900, height: 600))
        text.string = "double click selects this word"
        text.font = NSFont.monospacedSystemFont(ofSize: 20, weight: .regular)
        text.isEditable = false
        text.isSelectable = true
        text.textContainerInset = .zero
        text.delegate = self
        addSubview(text)
    }
    required init?(coder: NSCoder) { fatalError() }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override var acceptsFirstResponder: Bool { true }
    func record(_ event: NSEvent) {
        events.append(["type": event.type.rawValue, "clicks": event.clickCount,
            "deltaX": event.deltaX, "deltaY": event.deltaY, "timestamp": event.timestamp, "x": event.locationInWindow.x,
            "y": event.locationInWindow.y, "button": event.buttonNumber])
        if events.count > 128 { events.removeFirst(events.count - 128) }
        dirty = true
    }
    override func mouseDown(with event: NSEvent) {
        clicks += 1
        let point = convert(event.locationInWindow, from: nil)
        dragging = square.contains(point)
        grab = NSPoint(x: point.x - square.minX, y: point.y - square.minY)
        dirty = true
        needsDisplay = true
    }
    override func mouseDragged(with event: NSEvent) {
        if dragging {
            let point = convert(event.locationInWindow, from: nil)
            square.origin = NSPoint(x: point.x - grab.x, y: point.y - grab.y)
            dirty = true
            needsDisplay = true
        }
    }
    override func mouseUp(with event: NSEvent) { dragging = false; dirty = true }
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    func windowDidMove(_ notification: Notification) { dirty = true }
    func textViewDidChangeSelection(_ notification: Notification) { dirty = true }
    override func draw(_ dirtyRect: NSRect) {
        NSColor(calibratedWhite: 0.12, alpha: 1).setFill(); bounds.fill()
        NSColor.systemOrange.setFill(); square.fill()
        let text = "Ascry mouse reliability target\nDrag the orange square or the native title bar.\nClicks received: \(clicks)"
        (text as NSString).draw(at: NSPoint(x: 30, y: bounds.height - 110), withAttributes: [
            .font: NSFont.systemFont(ofSize: 24), .foregroundColor: NSColor.white])
    }
    func flush() {
        guard dirty, let window = window, let screen = window.screen else { return }
        let frame = window.frame
        let content = window.convertToScreen(convert(bounds, to: nil))
        let top = screen.frame.maxY
        let data: [String: Any] = [
            "pid": ProcessInfo.processInfo.processIdentifier,
            "window": ["x": frame.minX, "y": top - frame.maxY, "width": frame.width, "height": frame.height],
            "content": ["x": content.minX, "y": top - content.maxY, "width": content.width, "height": content.height],
            "square": ["x": square.minX, "y": square.minY, "width": square.width, "height": square.height],
            "doubleClickInterval": NSEvent.doubleClickInterval, "selectedText": (text.string as NSString).substring(with: text.selectedRange()), "clicks": clicks, "events": events]
        if let json = try? JSONSerialization.data(withJSONObject: data, options: [.sortedKeys]) {
            try? json.write(to: output, options: .atomic)
        }
        dirty = false
    }
}
let app = NSApplication.shared
app.setActivationPolicy(.regular)
guard CommandLine.arguments.count == 2 else {
    fputs("usage: mouse-target STATE_JSON_PATH\n", stderr)
    exit(2)
}
let output = URL(fileURLWithPath: CommandLine.arguments[1])
let view = Target(output: output)
let window = NSWindow(contentRect: NSRect(x: 160, y: 220, width: 900, height: 600),
    styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
window.title = "Ascry Mouse Test"
window.contentView = view
window.delegate = view
app.delegate = view
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
let monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .leftMouseDragged, .rightMouseDown, .rightMouseUp, .otherMouseDown, .otherMouseUp]) { event in
    if event.window === window { view.record(event) }
    return event
}
let timer = Timer(timeInterval: 0.05, repeats: true) { _ in view.flush() }
RunLoop.main.add(timer, forMode: .common)
view.flush()
app.run()
