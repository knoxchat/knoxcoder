//! The views' clipboard when GTK runs on Wayland: GPUI's clipboard, carried into GTK's before a paste and out of it
//! after the page copies.
//!
//! GTK's Wayland connection is not GPUI's, and none of its surfaces ever has the keyboard (the views are offscreen
//! windows). A compositor offers the selection only to the client with the keyboard focus (`wl_data_device.selection`,
//! Weston's `weston_seat_send_selection`), so GTK never sees what another program copied: WebKit's Paste pasted
//! nothing. And it takes `wl_data_device.set_selection` only with the serial of a recent input event of that client,
//! which GTK's connection never receives (Weston's `weston_seat_set_selection` drops a serial older than the current
//! selection's): WebKit's Copy reached GTK's own clipboard and no other program. GTK keeps that clipboard in the process
//! all the same, and serves WebKit's Paste from it, so the views keep GTK's CLIPBOARD filled with GPUI's (`Mirror`),
//! which has the keyboard, right before each paste (`paste`), and hand GPUI what WebKit copies there (`Mirror`'s drop).
//! On X11 GTK's connection reads and owns the X selection as any client does, and none of this runs (`bridged`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gpui::{App, ClipboardEntry, ClipboardItem};
use gtk::prelude::*;
use gtk::{gdk, glib};

use super::{Offscreen, pump};

thread_local! {
    /// What the next `sync` does: the views to paste into, and the text WebKit copied, once read.
    static PENDING: RefCell<Pending> = RefCell::new(Pending::default());
    /// Set while `Mirror::set` replaces GTK's contents, whose previous `Mirror` GTK drops then: no copy of the page's.
    static REPLACING: Cell<bool> = const { Cell::new(false) };
    /// `bridged`, once GTK has a display.
    static BRIDGED: Cell<Option<bool>> = const { Cell::new(None) };
    /// Whether `sync` has put a first `Mirror` in GTK's CLIPBOARD.
    static CLAIMED: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
struct Pending {
    pastes: Vec<Weak<Offscreen>>,
    /// What replaced a `Mirror`: the text, or `None` for contents without text, which `sync` replaces with a `Mirror`
    /// again to see the next copy.
    copied: Option<Option<String>>,
}

/// Whether GTK's clipboard is apart from GPUI's: GDK on Wayland (`gdk::Display`'s type), whatever GPUI runs on.
pub(super) fn bridged() -> bool {
    BRIDGED.with(|bridged| match bridged.get() {
        Some(bridged) => bridged,
        None => {
            let Some(display) = gdk::Display::default() else { return false };
            let wayland = is_wayland(display.type_().name());
            bridged.set(Some(wayland));
            wayland
        }
    })
}

fn is_wayland(display_type: &str) -> bool {
    display_type == "GdkWaylandDisplay"
}

/// Pastes GPUI's clipboard into `view` (`Offscreen::paste_from_gtk`) at the next `sync`, which has the `App`.
pub(super) fn paste(view: &Rc<Offscreen>) {
    PENDING.with(|pending| pending.borrow_mut().pastes.push(Rc::downgrade(view)));
    pump::nudge_pump();
}

/// Run by `pump_gtk` after GTK's events, with the `App`: hands GPUI the text the page copied, and fills GTK's CLIPBOARD
/// with GPUI's before each pending paste. Before any of that, puts a first `Mirror` in GTK's CLIPBOARD once a view
/// exists, so the page's first copy is seen too.
pub(super) fn sync(cx: &mut App) {
    let (pastes, copied) = PENDING.with(|pending| {
        let mut pending = pending.borrow_mut();
        (std::mem::take(&mut pending.pastes), pending.copied.take())
    });
    match copied {
        Some(Some(text)) => {
            let item = ClipboardItem::new_string(text);
            cx.write_to_clipboard(item.clone());
            Mirror::set(Offer::of(Some(&item)));
        }
        Some(None) => Mirror::set(Offer::Empty),
        None if !CLAIMED.get() && !super::live_views().is_empty() => Mirror::set(Offer::Empty),
        None => {}
    }
    for view in pastes {
        let Some(view) = view.upgrade() else { continue };
        Mirror::set(Offer::of(cx.read_from_clipboard().as_ref()));
        view.paste_from_gtk();
        pump::nudge_pump();
    }
}

/// What GTK's CLIPBOARD offers of GPUI's: its text, else its image in the image's own format, else nothing. GPUI reads
/// a Wayland selection's text before its image, so an offer of both is its text here.
#[derive(Debug, PartialEq)]
enum Offer {
    Empty,
    Text(String),
    Image { mime: &'static str, bytes: Vec<u8> },
}

impl Offer {
    fn of(item: Option<&ClipboardItem>) -> Self {
        let Some(item) = item else { return Offer::Empty };
        if let Some(text) = item.text() {
            return Offer::Text(text);
        }
        item.entries()
            .iter()
            .find_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(Offer::Image { mime: image.format.mime_type(), bytes: image.bytes.clone() }),
                _ => None,
            })
            .unwrap_or(Offer::Empty)
    }

    /// The targets GTK offers for it: GTK's text targets (`gtk_target_list_add_text_targets`) or the image's MIME type.
    fn targets(&self) -> Vec<&'static str> {
        match self {
            Offer::Empty => Vec::new(),
            Offer::Text(_) => vec!["UTF8_STRING", "text/plain;charset=utf-8", "TEXT", "STRING", "COMPOUND_TEXT", "text/plain"],
            Offer::Image { mime, .. } => vec![mime],
        }
    }
}

/// GTK's CLIPBOARD contents as `sync` sets them. GTK drops them when anything else in the process sets the CLIPBOARD,
/// WebKit's Copy or a page's `execCommand('copy')` or `navigator.clipboard`: the drop reads what was set, for the next
/// `sync` to hand GPUI. GTK sends no `owner-change` for its own process's change on Wayland.
struct Mirror {
    offer: Offer,
}

impl Mirror {
    fn set(offer: Offer) {
        let targets: Vec<gtk::TargetEntry> = offer.targets().into_iter().map(|target| gtk::TargetEntry::new(target, gtk::TargetFlags::empty(), 0)).collect();
        let mirror = Mirror { offer };
        REPLACING.set(true);
        if !gtk::Clipboard::get(&gdk::Atom::intern("CLIPBOARD")).set_with_data(&targets, move |_, selection, _| mirror.serve(selection)) {
            eprintln!("[webview] GTK took no clipboard contents: the views' copies stay in GTK");
        }
        REPLACING.set(false);
        CLAIMED.set(true);
    }

    fn serve(&self, selection: &gtk::SelectionData) {
        match &self.offer {
            Offer::Empty => {}
            Offer::Text(text) => {
                selection.set_text(text);
            }
            Offer::Image { mime, bytes } => selection.set(&gdk::Atom::intern(mime), 8, bytes),
        }
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        if REPLACING.get() {
            return;
        }
        // GTK drops the contents in the middle of the new owner's set: what it set is readable once that returns. The
        // process's own contents answer at once, inside `request_text`.
        glib::idle_add_local_once(|| {
            gtk::Clipboard::get(&gdk::Atom::intern("CLIPBOARD")).request_text(|_, text| {
                PENDING.with(|pending| pending.borrow_mut().copied = Some(text.map(str::to_owned)));
                pump::nudge_pump();
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};

    use super::{Offer, is_wayland};

    #[test]
    fn only_gdks_wayland_display_has_a_clipboard_apart_from_gpuis() {
        assert!(is_wayland("GdkWaylandDisplay"));
        assert!(!is_wayland("GdkX11Display"));
    }

    #[test]
    fn gtk_offers_gpuis_text_else_its_image_in_its_own_format_else_nothing() {
        assert_eq!(Offer::of(None), Offer::Empty);
        let text = ClipboardItem::new_string("a\nb".into());
        assert_eq!(Offer::of(Some(&text)), Offer::Text("a\nb".into()));
        assert!(Offer::of(Some(&text)).targets().contains(&"UTF8_STRING"));
        assert!(Offer::of(Some(&text)).targets().contains(&"text/plain;charset=utf-8"));
        // WSLg's Weston offers a Windows image (CF_DIB) as image/bmp only.
        let image = ClipboardItem { entries: vec![ClipboardEntry::Image(Image::from_bytes(ImageFormat::Bmp, b"BM".to_vec()))] };
        assert_eq!(Offer::of(Some(&image)), Offer::Image { mime: "image/bmp", bytes: b"BM".to_vec() });
        assert_eq!(Offer::of(Some(&image)).targets(), vec!["image/bmp"]);
        assert!(Offer::Empty.targets().is_empty());
    }
}
