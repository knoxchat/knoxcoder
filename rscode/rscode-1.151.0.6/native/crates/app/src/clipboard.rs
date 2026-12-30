//! electron-browser clipboardService.ts (`NativeClipboardService`) for what GPUI's clipboard lacks: the file
//! list Explorer copies (`code/file-list`), the HTML beside copied text and the macOS find pasteboard. Text goes through `cx.write_to_clipboard`.

use std::path::{Path, PathBuf};

use gpui::App;

use crate::editor_history::{file_path, file_uri_string};

const FILE_FORMAT: &str = "code/file-list";
/// `NSPasteboardTypeHTML` on macOS, CF_HTML's registered name on Windows, Chromium's `kMimeTypeHtml` elsewhere.
const HTML_FORMAT: &str = if cfg!(target_os = "macos") {
    "public.html"
} else if cfg!(target_os = "windows") {
    "HTML Format"
} else {
    "text/html"
};
/// What Chromium's clipboard writer puts before the HTML: macOS's `<meta charset>`, the X11 and Ozone writers'
/// content-type `<meta>`.
const HTML_PREFIX: &str = if cfg!(target_os = "macos") { "<meta charset='utf-8'>" } else { "<meta http-equiv=\"content-type\" content=\"text/html; charset=utf-8\">" };

/// `writeResources`: the files' URIs, one per line, replace the clipboard; an empty list leaves it.
pub fn write_resources(paths: &[PathBuf], cx: &App) {
    if paths.is_empty() {
        return;
    }
    let uris: Vec<String> = paths.iter().map(|path| file_uri_string(path)).collect();
    pasteboard::write_data(FILE_FORMAT, uris.join("\n").as_bytes(), cx);
}

/// `readResources`: the copied files; anything that is not a `file:` URI is dropped (clipboard data is untrusted).
pub fn read_resources(cx: &App) -> Vec<PathBuf> {
    let Some(data) = pasteboard::read_data(FILE_FORMAT, cx) else { return Vec::new() };
    String::from_utf8_lossy(&data).split('\n').filter_map(file_path).collect()
}

/// terminal.clipboard.contribution.ts `paste`: the first of `readResources`, when it is a `file:` URI.
pub fn first_file_resource(cx: &App) -> Option<PathBuf> {
    let data = pasteboard::read_data(FILE_FORMAT, cx)?;
    String::from_utf8_lossy(&data).split('\n').next().and_then(file_path)
}

/// The clipboard's `code/file-list` as raw lines, URIs that are not files included.
#[cfg(test)]
pub(crate) fn write_resource_uris(uris: &[&str], cx: &App) {
    pasteboard::write_data(FILE_FORMAT, uris.join("\n").as_bytes(), cx);
}

/// `hasResources`.
pub fn has_resources(cx: &App) -> bool {
    pasteboard::has(FILE_FORMAT, cx)
}

/// The HTML of the text just copied, as Chromium puts a copy event's `text/html` beside its text: after `HTML_PREFIX`,
/// as CF_HTML on Windows.
pub fn write_html(html: &str, cx: &App) {
    let data = if cfg!(target_os = "windows") { cf_html(html) } else { format!("{HTML_PREFIX}{html}").into_bytes() };
    pasteboard::add_data(HTML_FORMAT, &data, cx);
}

/// Chromium's clipboard_util_win.cc `HtmlToCFHtml` without a base URL: the offsets header, the HTML as the fragment
/// of a document, and the NUL `CreateGlobalData` copies.
fn cf_html(html: &str) -> Vec<u8> {
    const START_MARKUP: &str = "<html>\r\n<body>\r\n<!--StartFragment-->";
    const END_MARKUP: &str = "<!--EndFragment-->\r\n</body>\r\n</html>";
    let start_html = 105;
    let start_fragment = start_html + START_MARKUP.len();
    let end_fragment = start_fragment + html.len();
    let end_html = end_fragment + END_MARKUP.len();
    let header = format!("Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n");
    format!("{header}{START_MARKUP}{html}{END_MARKUP}\0").into_bytes()
}

/// `readFindText` and `writeFindText`.
pub use pasteboard::{read_find_text, write_find_text};

/// `resources.distinctParents`: the paths not inside another one of them.
pub fn distinct_parents(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let inside_another = |path: &Path| paths.iter().any(|other| other != path && path.starts_with(other));
    paths.iter().filter(|path| !inside_another(path)).cloned().collect()
}

#[cfg(all(not(test), target_os = "macos"))]
mod pasteboard {
    use objc2_app_kit::{NSPasteboard, NSPasteboardNameFind, NSPasteboardTypeString};
    use objc2_foundation::{NSArray, NSData, NSString};

    /// Electron's `writeBuffer`: the clipboard is cleared, then holds the data under the format as its type.
    pub fn write_data(format: &str, data: &[u8], _cx: &gpui::App) {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        pasteboard.setData_forType(Some(&NSData::with_bytes(data)), &NSString::from_str(format));
    }

    /// One more type beside what the clipboard holds.
    pub fn add_data(format: &str, data: &[u8], _cx: &gpui::App) {
        NSPasteboard::generalPasteboard().setData_forType(Some(&NSData::with_bytes(data)), &NSString::from_str(format));
    }

    pub fn read_data(format: &str, _cx: &gpui::App) -> Option<Vec<u8>> {
        NSPasteboard::generalPasteboard().dataForType(&NSString::from_str(format)).map(|data| data.to_vec())
    }

    pub fn has(format: &str, _cx: &gpui::App) -> bool {
        let types = NSArray::from_retained_slice(&[NSString::from_str(format)]);
        NSPasteboard::generalPasteboard().availableTypeFromArray(&types).is_some()
    }

    pub fn read_find_text() -> String {
        // SAFETY: AppKit's constants are initialized before main.
        let (find, string) = unsafe { (NSPasteboardNameFind, NSPasteboardTypeString) };
        NSPasteboard::pasteboardWithName(find).stringForType(string).map(|text| text.to_string()).unwrap_or_default()
    }

    pub fn write_find_text(text: &str) {
        // SAFETY: AppKit's constants are initialized before main.
        let (find, string) = unsafe { (NSPasteboardNameFind, NSPasteboardTypeString) };
        let pasteboard = NSPasteboard::pasteboardWithName(find);
        pasteboard.clearContents();
        pasteboard.setString_forType(&NSString::from_str(text), string);
    }
}

/// Chromium's Linux clipboard (X11 and Ozone): each format is its own MIME type beside the text, here through GPUI's
/// selection owner. The find text is macOS-only upstream too: clipboardService.ts reads and writes it only
/// `if (isMacintosh)`.
#[cfg(all(not(test), target_os = "linux"))]
mod pasteboard {
    use gpui::App;

    /// Electron's `writeBuffer`: the clipboard is cleared, then holds the data under the format as its MIME type.
    pub fn write_data(format: &str, data: &[u8], cx: &App) {
        cx.write_clipboard_format(format, data.to_vec(), false);
    }

    /// One more MIME type beside the text the app just wrote.
    pub fn add_data(format: &str, data: &[u8], cx: &App) {
        cx.write_clipboard_format(format, data.to_vec(), true);
    }

    pub fn read_data(format: &str, cx: &App) -> Option<Vec<u8>> {
        cx.read_clipboard_format(format)
    }

    pub fn has(format: &str, cx: &App) -> bool {
        read_data(format, cx).is_some()
    }

    pub fn read_find_text() -> String {
        String::new()
    }

    pub fn write_find_text(_text: &str) {}
}

/// Chromium's Windows clipboard: each format is the clipboard format registered under its name, through GPUI's
/// clipboard. The find text is macOS-only upstream.
#[cfg(all(not(test), target_os = "windows"))]
mod pasteboard {
    use gpui::App;

    /// Electron's `writeBuffer`: the clipboard is emptied, then holds the data under the format.
    pub fn write_data(format: &str, data: &[u8], cx: &App) {
        cx.write_clipboard_format(format, data.to_vec(), false);
    }

    /// One more format beside the text the app just wrote.
    pub fn add_data(format: &str, data: &[u8], cx: &App) {
        cx.write_clipboard_format(format, data.to_vec(), true);
    }

    /// The data up to its first NUL: `GlobalSize` may round the block up.
    pub fn read_data(format: &str, cx: &App) -> Option<Vec<u8>> {
        let mut data = cx.read_clipboard_format(format)?;
        data.truncate(data.iter().position(|byte| *byte == 0).unwrap_or(data.len()));
        Some(data)
    }

    pub fn has(format: &str, cx: &App) -> bool {
        read_data(format, cx).is_some()
    }

    pub fn read_find_text() -> String {
        String::new()
    }

    pub fn write_find_text(_text: &str) {}
}

/// Tests run in parallel and must not touch the machine's pasteboards: each test thread has its own.
#[cfg(test)]
mod pasteboard {
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        static GENERAL: RefCell<HashMap<String, Vec<u8>>> = RefCell::default();
        static FIND: RefCell<String> = RefCell::default();
    }

    pub fn write_data(format: &str, data: &[u8], _cx: &gpui::App) {
        GENERAL.with_borrow_mut(|general| *general = HashMap::from([(format.to_string(), data.to_vec())]));
    }

    pub fn add_data(format: &str, data: &[u8], _cx: &gpui::App) {
        GENERAL.with_borrow_mut(|general| general.insert(format.to_string(), data.to_vec()));
    }

    pub fn read_data(format: &str, _cx: &gpui::App) -> Option<Vec<u8>> {
        GENERAL.with_borrow(|general| general.get(format).cloned())
    }

    pub fn has(format: &str, _cx: &gpui::App) -> bool {
        GENERAL.with_borrow(|general| general.contains_key(format))
    }

    pub fn read_find_text() -> String {
        FIND.with_borrow(|find| find.clone())
    }

    pub fn write_find_text(text: &str) {
        FIND.with_borrow_mut(|find| *find = text.to_string());
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    #[gpui::test]
    fn copied_files_round_trip_as_file_uris_and_other_uris_are_dropped(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let paths = vec![PathBuf::from("/tmp/a b/c#.txt"), PathBuf::from("/tmp/d")];
            assert!(!super::has_resources(cx));
            super::write_resources(&[], cx);
            assert!(!super::has_resources(cx), "an empty list leaves the clipboard");
            super::write_resources(&paths, cx);
            assert_eq!(super::pasteboard::read_data(super::FILE_FORMAT, cx).unwrap(), b"file:///tmp/a%20b/c%23.txt\nfile:///tmp/d");
            assert_eq!(super::read_resources(cx), paths);
            super::pasteboard::write_data(super::FILE_FORMAT, b"untitled:Untitled-1\nfile:///tmp/e", cx);
            assert_eq!(super::read_resources(cx), [PathBuf::from("/tmp/e")]);
            assert_eq!(super::first_file_resource(cx), None, "the terminal's paste takes only the first resource");
            super::write_resources(&paths, cx);
            assert_eq!(super::first_file_resource(cx), Some(paths[0].clone()));
        });
    }

    #[test]
    fn cf_html_offsets_point_at_the_document_and_the_fragment() {
        let data = String::from_utf8(super::cf_html("<b>é</b>")).unwrap();
        let offset = |name: &str| data.lines().find_map(|line| line.strip_prefix(name)).unwrap().parse::<usize>().unwrap();
        assert_eq!(offset("StartHTML:"), data.find("<html>").unwrap());
        assert_eq!(&data[offset("StartFragment:")..offset("EndFragment:")], "<b>é</b>");
        assert!(data[..offset("EndHTML:")].ends_with("</html>"));
        assert!(data.ends_with("</html>\0"));
    }

    #[test]
    fn distinct_parents_drops_paths_inside_another() {
        let paths = vec![PathBuf::from("/a/b"), PathBuf::from("/a"), PathBuf::from("/ab")];
        assert_eq!(super::distinct_parents(paths), [PathBuf::from("/a"), PathBuf::from("/ab")]);
    }
}
