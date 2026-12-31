// Checks native/crates/app/src/webview/input_color_scheme.js, the dark color scheme of the extension frames' text fields
// on macOS (rscode#1273). Shows, in a WKWebView with the script as the app's host page has it (a document-start script
// of the top frame), a page that parses an extension document as index.html's `toContentHtml` does and writes it into
// a frame. In the frame a dark field has an opaque `::selection` background, as the Claude Code chat input has
// (`color-mix(in srgb, var(--app-theme-accent) 38%, var(--app-raised))`). The check selects the field's text and reads
// the selection's color from a snapshot: WebKit's dark appearance keeps it at 80% alpha, where `blendWithWhite` would
// draw a dark navy. It also checks that a light theme, the extension's own `color-scheme` on a field and the inputs
// that are not text fields (a checkbox, a date picker) keep theirs.
// Prints one JSON line per step; exits 1 when a step fails. `--without` leaves the script out, to see the failure.
// Usage: swift port/tools/extensions/selection-color-check.swift <input_color_scheme.js> [--without]
import AppKit
import WebKit

let arguments = CommandLine.arguments
let script = try String(contentsOfFile: arguments[1], encoding: .utf8)
let withScript = !arguments.contains("--without")

// The field and its selection, sRGB: RenderThemeMac's dark path draws the selection at 80% alpha over the field.
let field = (r: 0x25, g: 0x26, b: 0x26)
let selection = (r: 0x5f, g: 0x7a, b: 0xa0)
let expected = (r: (selection.r * 4 + field.r) / 5, g: (selection.g * 4 + field.g) / 5, b: (selection.b * 4 + field.b) / 5)

let document = """
<!DOCTYPE html><html><head><style>
html, body { margin: 0; background: #191a1b; }
textarea { position: fixed; left: 0; top: 0; width: 600px; height: 120px; padding: 20px; border: 0; outline: none; resize: none;
  font: 64px/80px -apple-system, sans-serif; color: #e9e9e9; background: #252626; caret-color: transparent; }
textarea::selection { background: #5f7aa0; color: #e9e9e9; }
#own { color-scheme: light; top: 200px; }
</style></head><body><textarea id="field">mmmmmm</textarea><textarea id="own"></textarea><div contenteditable id="editable">x</div><input id="text"><input type="search"><input type="checkbox"><input type="DATE"></body></html>
"""

let page = """
<!DOCTYPE html><html><body style="margin:0"><iframe id="frame" style="border:0;width:800px;height:400px"></iframe><script>
const source = \(String(data: try JSONSerialization.data(withJSONObject: [document], options: []), encoding: .utf8)!)[0];
window.show = theme => {
  const parsed = new DOMParser().parseFromString(source, 'text/html');
  parsed.body.className = theme;
  document.getElementById('frame').srcdoc = '<!DOCTYPE html>' + parsed.documentElement.outerHTML;
};
show('vscode-dark');
</script></body></html>
"""

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let configuration = WKWebViewConfiguration()
if withScript {
    configuration.userContentController.addUserScript(WKUserScript(source: script, injectionTime: .atDocumentStart, forMainFrameOnly: true))
}
let webView = WKWebView(frame: NSRect(x: 0, y: 0, width: 800, height: 400), configuration: configuration)
let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 800, height: 400), styleMask: [.titled], backing: .buffered, defer: false)
window.contentView = webView
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
webView.loadHTMLString(page, baseURL: URL(string: "https://selection-color-check.invalid/"))

@MainActor func evaluate(_ script: String) async -> String {
    do {
        return "\(try await webView.evaluateJavaScript(script) ?? "")"
    } catch {
        return "<\((error as NSError).userInfo["WKJavaScriptExceptionMessage"] ?? error)>"
    }
}

@MainActor func pause(_ milliseconds: UInt64 = 150) async {
    try? await Task.sleep(nanoseconds: milliseconds * 1_000_000)
}

/// Waits for the frame of `theme`: after `show`, the old frame still has the field until the new `srcdoc` loads.
@MainActor func waitForFrame(_ theme: String) async {
    for _ in 0..<100 where await evaluate("String(frames[0]?.document.body?.className === '\(theme)' && !!frames[0].document.getElementById('field'))") != "true" {
        await pause(100)
    }
}

var failed = false
@MainActor func report(_ step: String, _ ok: Bool, _ got: String, _ want: String) {
    failed = failed || !ok
    let line: [String: Any] = ["step": step, "ok": ok, "got": got, "expected": want]
    print(String(data: try! JSONSerialization.data(withJSONObject: line, options: [.sortedKeys]), encoding: .utf8)!)
}

/// The most frequent color, in sRGB, of the snapshot's area between the selected glyphs' tops and bottoms.
@MainActor func selectionColor() async -> (r: Int, g: Int, b: Int)? {
    let configuration = WKSnapshotConfiguration()
    configuration.rect = NSRect(x: 0, y: 0, width: 800, height: 400)
    guard let image = try? await webView.takeSnapshot(configuration: configuration),
          let tiff = image.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff),
          let srgb = rep.converting(to: .sRGB, renderingIntent: .default) else { return nil }
    let scale = CGFloat(srgb.pixelsWide) / 800
    var counts: [Int: Int] = [:]
    for y in stride(from: 30, to: 110, by: 2) {
        for x in stride(from: 24, to: 300, by: 2) {
            guard let color = srgb.colorAt(x: Int(CGFloat(x) * scale), y: Int(CGFloat(y) * scale)) else { continue }
            let key = Int(color.redComponent * 255 + 0.5) << 16 | Int(color.greenComponent * 255 + 0.5) << 8 | Int(color.blueComponent * 255 + 0.5)
            counts[key, default: 0] += 1
        }
    }
    let text = 0xe9e9e9, background = field.r << 16 | field.g << 8 | field.b
    guard let (key, _) = counts.filter({ $0.key != text && $0.key != background }).max(by: { $0.value < $1.value }) else { return nil }
    return (key >> 16 & 0xff, key >> 8 & 0xff, key & 0xff)
}

func hex(_ color: (r: Int, g: Int, b: Int)) -> String { String(format: "#%02x%02x%02x", color.r, color.g, color.b) }

Task { @MainActor in
    await waitForFrame("vscode-dark")
    let schemes = await evaluate("[...frames[0].document.querySelectorAll('textarea, [contenteditable], input')].map(e => getComputedStyle(e).colorScheme).join(',')")
    let dark = "dark,light,dark,dark,dark,normal,normal"
    report("dark theme: the text fields take dark, the extension's own scheme and the other controls stay", schemes == dark, schemes, dark)

    window.makeFirstResponder(webView)
    _ = await evaluate("(() => { const field = frames[0].document.getElementById('field'); frames[0].focus(); field.focus(); field.setSelectionRange(0, field.value.length); })()")
    await pause(500)
    if let color = await selectionColor() {
        let distance = max(abs(color.r - expected.r), abs(color.g - expected.g), abs(color.b - expected.b))
        report("dark theme: the selection keeps its color at 80% alpha", distance <= 6, hex(color), hex(expected))
    } else {
        report("dark theme: the selection keeps its color at 80% alpha", false, "no snapshot", hex(expected))
    }

    _ = await evaluate("show('vscode-light')")
    await waitForFrame("vscode-light")
    let light = await evaluate("[...frames[0].document.querySelectorAll('textarea, [contenteditable], input')].map(e => getComputedStyle(e).colorScheme).join(',')")
    let normal = "normal,light,normal,normal,normal,normal,normal"
    report("light theme: the fields keep the normal scheme", light == normal, light, normal)
    exit(failed ? 1 : 0)
}
app.run()
