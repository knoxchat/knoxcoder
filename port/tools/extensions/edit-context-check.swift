// The WebKit half of port/tools/extensions/edit-context-check: shows <page.html> in a WKWebView with edit_context.js as the
// app's host page has it (a document-start script of the top frame), then types, selects, deletes and composes in the
// Markdown Editor the page mounts. Composition goes through NSTextInputClient's setMarkedText and insertText, the calls
// an input method makes. Prints one JSON line per step; exits 1 when a step's text is not the expected one.
// Usage: swift port/tools/extensions/edit-context-check.swift <edit_context.js> <page.html>
import AppKit
import WebKit

let arguments = CommandLine.arguments
let polyfill = try String(contentsOfFile: arguments[1], encoding: .utf8)
let page = try String(contentsOfFile: arguments[2], encoding: .utf8)

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let configuration = WKWebViewConfiguration()
configuration.userContentController.addUserScript(WKUserScript(source: polyfill, injectionTime: .atDocumentStart, forMainFrameOnly: true))
let webView = WKWebView(frame: NSRect(x: 0, y: 0, width: 800, height: 600), configuration: configuration)
let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 800, height: 600), styleMask: [.titled], backing: .buffered, defer: false)
window.contentView = webView
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
webView.loadHTMLString(page, baseURL: URL(string: "https://edit-context-check.invalid/"))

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

@MainActor func key(_ characters: String, _ keyCode: UInt16, _ modifiers: NSEvent.ModifierFlags = []) async {
    for type in [NSEvent.EventType.keyDown, .keyUp] {
        let event = NSEvent.keyEvent(with: type, location: .zero, modifierFlags: modifiers, timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil, characters: characters, charactersIgnoringModifiers: characters, isARepeat: false, keyCode: keyCode)!
        type == .keyDown ? webView.keyDown(with: event) : webView.keyUp(with: event)
    }
    await pause(60)
}

// Index = virtual key code (kVK_ANSI_*), as port/tools/ui/ui-pair has it.
let keyCodes: [Character] = ["a", "s", "d", "f", "h", "g", "z", "x", "c", "v", " ", "b", "q", "w", "e", "r", "y", "t", "1", "2", "3", "4", "6", "5", "=", "9", "7", "-", "8", "0", "]", "o", "u", "[", "i", "p", "\n", "l", "j", "'", "k", ";", "\\", ",", "/", "n", "m", "."]

@MainActor func type(_ text: String) async {
    for character in text {
        let keyCode = character == " " ? 49 : UInt16(keyCodes.firstIndex(of: Character(character.lowercased()))!)
        await key(String(character), keyCode, character.isUppercase ? .shift : [])
    }
}

let markedNone = NSRange(location: NSNotFound, length: 0)
typealias SetMarkedText = @convention(c) (AnyObject, Selector, AnyObject, NSRange, NSRange) -> Void
typealias InsertText = @convention(c) (AnyObject, Selector, AnyObject, NSRange) -> Void

@MainActor func setMarkedText(_ text: String) async {
    let selector = NSSelectorFromString("setMarkedText:selectedRange:replacementRange:")
    unsafeBitCast(webView.method(for: selector), to: SetMarkedText.self)(webView, selector, text as NSString, NSRange(location: (text as NSString).length, length: 0), markedNone)
    await pause()
}

@MainActor func insertText(_ text: String) async {
    let selector = NSSelectorFromString("insertText:replacementRange:")
    unsafeBitCast(webView.method(for: selector), to: InsertText.self)(webView, selector, text as NSString, markedNone)
    await pause()
}

var failed = false
@MainActor func expect(_ step: String, _ expected: String) async {
    await pause()
    let text = await evaluate("frames[0].check.text()")
    let events = await evaluate("frames[0].check.takeEvents()")
    let ok = text == expected
    failed = failed || !ok
    let line: [String: Any] = ["step": step, "ok": ok, "text": text, "expected": expected, "events": events]
    print(String(data: try! JSONSerialization.data(withJSONObject: line, options: [.sortedKeys]), encoding: .utf8)!)
}

Task { @MainActor in
    for _ in 0..<100 where await evaluate("String(!!frames[0]?.check)") != "true" {
        await pause(100)
    }
    let started = await evaluate("frames[0].check.start(), typeof frames[0].EditContext")
    let errors = await evaluate("JSON.stringify(errors)")
    print("{\"EditContext\":\"\(started)\",\"errors\":\(errors)}")
    await pause(300)
    await expect("focus", "Hello world\n")
    let focus = await evaluate("frames[0].check.focus()")
    print("{\"focus\":\"\(focus)\"}")
    await type(" there")
    await expect("type", "Hello there world\n")
    await setMarkedText("k")
    await setMarkedText("か")
    await setMarkedText("かん")
    await expect("composing", "Hello thereかん world\n")
    await insertText("漢")
    await expect("commit", "Hello there漢 world\n")
    await setMarkedText("´")
    await insertText("é")
    await expect("dead key", "Hello there漢é world\n")
    await key("\u{7f}", 51)
    await key("\u{7f}", 51)
    await expect("backspace", "Hello there world\n")
    for _ in 0..<5 {
        await key("\u{F702}", 123, .shift)
    }
    await type("X")
    await expect("select and replace", "Hello X world\n")
    let composing = await evaluate("frames[0].check.commitKeydown()")
    failed = failed || composing != "true,false,false"
    print("{\"step\":\"commit keydown isComposing\",\"ok\":\(composing == "true,false,false"),\"got\":\"\(composing)\",\"expected\":\"true,false,false\"}")
    exit(failed ? 1 : 0)
}
app.run()
