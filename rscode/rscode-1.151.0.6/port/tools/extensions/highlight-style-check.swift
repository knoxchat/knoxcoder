// Checks native/crates/app/src/webview/highlight_style.js, which keeps registered CSS custom highlights from slowing
// WebKit's paints down (rscode#1619). Shows, in a WKWebView with the script as the app's host page has it (a document-start script of
// the top frame), a page that parses an extension document as index.html's `toContentHtml` does and writes it into a
// frame: a conversation of 400 messages under `:has()` rules, with `::highlight()` rules for a part of it only, as the
// Claude Code chat has. It checks that a registered highlight, empty or not, does not slow a paint down, and that the
// highlight draws where the page's rules match and nowhere else.
// Prints one JSON line per step; exits 1 when a step fails. `--without` leaves the script out, to see the failure.
// Usage: swift port/tools/extensions/highlight-style-check.swift <highlight_style.js> [--without]
import AppKit
import WebKit

let arguments = CommandLine.arguments
let script = try String(contentsOfFile: arguments[1], encoding: .utf8)
let withScript = !arguments.contains("--without")

let document = """
<!DOCTYPE html><html><head><style>
html, body { margin: 0; background: #ffffff; color: #000000; font: 14px/20px -apple-system, sans-serif; }
#marked { font: 60px/80px -apple-system, sans-serif; }
\((0..<8).map { "div:has(> .absent > .absent-\($0))::-webkit-scrollbar-thumb { background: red; }" }.joined(separator: "\n"))
::highlight(other) { background-color: red; }
#marked::highlight(mark) { background-color: #00ff00; }
</style></head><body><div id="marked">mmmmmm</div><div class="list">
\((0..<400).map { "<div class=\"message\"><p>Message \($0) with <code>code</code> and <b>bold</b> text</p></div>" }.joined())
</div></body></html>
"""

let page = """
<!DOCTYPE html><html><body style="margin:0"><iframe id="frame" style="border:0;width:800px;height:800px"></iframe><script>
const source = \(String(data: try JSONSerialization.data(withJSONObject: [document], options: []), encoding: .utf8)!)[0];
const parsed = new DOMParser().parseFromString(source, 'text/html');
document.getElementById('frame').srcdoc = '<!DOCTYPE html>' + parsed.documentElement.outerHTML;
</script></body></html>
"""

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let configuration = WKWebViewConfiguration()
if withScript {
    configuration.userContentController.addUserScript(WKUserScript(source: script, injectionTime: .atDocumentStart, forMainFrameOnly: true))
}
let webView = WKWebView(frame: NSRect(x: 0, y: 0, width: 800, height: 800), configuration: configuration)
let window = NSWindow(contentRect: webView.frame, styleMask: [.titled], backing: .buffered, defer: false)
window.contentView = webView
window.orderFront(nil)
webView.loadHTMLString(page, baseURL: URL(string: "https://highlight-style-check.invalid/"))

@MainActor func evaluate(_ script: String) async -> String {
    do {
        return "\(try await webView.evaluateJavaScript(script) ?? "")"
    } catch {
        return "<\((error as NSError).userInfo["WKJavaScriptExceptionMessage"] ?? error)>"
    }
}

var failed = false
@MainActor func report(_ step: String, _ ok: Bool, _ got: String, _ want: String) {
    failed = failed || !ok
    let line: [String: Any] = ["step": step, "ok": ok, "got": got, "expected": want]
    print(String(data: try! JSONSerialization.data(withJSONObject: line, options: [.sortedKeys]), encoding: .utf8)!)
}

/// Waits until WebKit has rendered a change to the highlights: a snapshot right after it still shows the old ones.
@MainActor func rendered() async {
    try? await Task.sleep(nanoseconds: 300_000_000)
}

/// The median time of a snapshot in milliseconds: WebKit paints the page for each.
@MainActor func paintTime() async -> Double {
    var times: [Double] = []
    for _ in 0..<7 {
        let start = Date()
        do {
            _ = try await webView.takeSnapshot(configuration: nil)
        } catch {
            report("a snapshot for the paint time", false, "\(error)", "a snapshot")
            exit(1)
        }
        times.append(Date().timeIntervalSince(start) * 1000)
    }
    return times.sorted()[3]
}

/// The number of sampled points of the highlight's green in a strip of the page.
@MainActor func greenPoints(top: Int, bottom: Int) async -> Int {
    await rendered()
    guard let image = try? await webView.takeSnapshot(configuration: nil),
          let tiff = image.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff) else { return -1 }
    let scale = CGFloat(rep.pixelsWide) / 800
    var green = 0
    for y in stride(from: top, to: bottom, by: 4) {
        for x in stride(from: 4, to: 200, by: 4) {
            guard let color = rep.colorAt(x: Int(CGFloat(x) * scale), y: Int(CGFloat(y) * scale))?.usingColorSpace(.sRGB) else { continue }
            green += color.greenComponent > 0.8 && color.redComponent < 0.5 ? 1 : 0
        }
    }
    return green
}

Task { @MainActor in
    for _ in 0..<100 where await evaluate("String(frames[0]?.document.readyState === 'complete' && frames[0].document.querySelectorAll('.message').length === 400)") != "true" {
        try? await Task.sleep(nanoseconds: 100_000_000)
    }
    await rendered()
    let plain = await paintTime()
    let limit = plain * 3 + 10
    let answer = await evaluate("(() => { const { CSS, Highlight } = frames[0]; const mark = frames[0].mark = new Highlight(); return [CSS.highlights.set('mark', mark) === CSS.highlights, CSS.highlights.set('1 odd)', new Highlight()).size, CSS.highlights.get('mark') === mark].join(); })()")
    report("the registry answers as before", answer == "true,2,true", answer, "true,2,true")
    let names = await evaluate("(() => { const { CSS, Highlight } = frames[0]; return ['', 'initial', 'inherit', 'unset', ''].map(name => { const highlight = new Highlight(); try { return CSS.highlights.set(name, highlight) === CSS.highlights && CSS.highlights.get(name) === highlight; } catch (error) { return error.name; } finally { CSS.highlights.delete(name); } }).join(); })()")
    report("an empty name and a CSS-wide keyword are registered as before", names == "true,true,true,true,true", names, "true,true,true,true,true")
    await rendered()
    let empty = await paintTime()
    report("an empty highlight does not slow a paint down", empty < limit, String(format: "%.1f ms", empty), String(format: "below %.1f ms", limit))

    _ = await evaluate("for (const element of frames[0].document.querySelectorAll('#marked, .message:nth-child(-n+5)')) { const range = new frames[0].Range(); range.selectNodeContents(element); frames[0].mark.add(range); } 1")
    let marked = await greenPoints(top: 10, bottom: 70)
    report("a highlight is drawn where the page has a rule for it", marked > 20, "\(marked) points", "over 20 points")
    let other = await greenPoints(top: 100, bottom: 300)
    report("a highlight is not drawn where the page has none", other == 0, "\(other) points", "0 points")
    let ranges = await paintTime()
    report("a highlight with ranges does not slow a paint down", ranges < limit, String(format: "%.1f ms", ranges), String(format: "below %.1f ms", limit))
    exit(failed ? 1 : 0)
}
app.run()
